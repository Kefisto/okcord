use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

/// Older ones stop working, so a leaked secret does not live on behind many new ones.
const MOST_SECRETS: u32 = 10;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub struct Store(Mutex<Connection>);

impl Store {
    pub fn open(path: &str) -> rusqlite::Result<Store> {
        let connection = Connection::open(path)?;
        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS secrets (hash BLOB PRIMARY KEY, user INTEGER NOT NULL, created INTEGER NOT NULL) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS secrets_user ON secrets (user);
             CREATE TABLE IF NOT EXISTS settings (user INTEGER PRIMARY KEY, written INTEGER NOT NULL, value BLOB NOT NULL);",
        )?;
        Ok(Store(Mutex::new(connection)))
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new secret for one more device of `user`. Only its hash is kept.
    pub fn issue(&self, user: u64, now: u64) -> rusqlite::Result<String> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("the system has no randomness");
        let secret: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut connection = self.lock();
        let change = connection.transaction()?;
        change.execute(
            "INSERT INTO secrets (hash, user, created) VALUES (?1, ?2, ?3)",
            params![hash(&secret), user as i64, now as i64],
        )?;
        change.execute(
            "DELETE FROM secrets WHERE user = ?1 AND hash NOT IN
             (SELECT hash FROM secrets WHERE user = ?1 ORDER BY created DESC LIMIT ?2)",
            params![user as i64, MOST_SECRETS],
        )?;
        change.commit()?;
        Ok(secret)
    }

    /// Whose request it is, from an Authorization of base64 `secret:user id`.
    pub fn user(&self, authorization: &str) -> rusqlite::Result<Option<u64>> {
        let parts = unbase64(authorization)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| {
                let (secret, user) = text.split_once(':')?;
                Some((secret.to_owned(), user.parse::<u64>().ok()?))
            });
        let Some((secret, user)) = parts else { return Ok(None) };
        let owner = self
            .lock()
            .query_row("SELECT user FROM secrets WHERE hash = ?1", [hash(&secret)], |row| {
                row.get::<_, i64>(0)
            })
            .optional()?;
        Ok(owner.map(|owner| owner as u64).filter(|&owner| owner == user))
    }

    pub fn written(&self, user: u64) -> rusqlite::Result<Option<u64>> {
        self.lock()
            .query_row("SELECT written FROM settings WHERE user = ?1", [user as i64], |row| {
                row.get::<_, i64>(0)
            })
            .optional()
            .map(|written| written.map(|written| written as u64))
    }

    pub fn settings(&self, user: u64) -> rusqlite::Result<Option<(u64, Vec<u8>)>> {
        self.lock()
            .query_row(
                "SELECT written, value FROM settings WHERE user = ?1",
                [user as i64],
                |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)),
            )
            .optional()
    }

    pub fn save(&self, user: u64, written: u64, value: &[u8]) -> rusqlite::Result<()> {
        self.lock()
            .execute(
                "INSERT OR REPLACE INTO settings (user, written, value) VALUES (?1, ?2, ?3)",
                params![user as i64, written as i64, value],
            )
            .map(drop)
    }

    pub fn delete_settings(&self, user: u64) -> rusqlite::Result<()> {
        self.lock()
            .execute("DELETE FROM settings WHERE user = ?1", [user as i64])
            .map(drop)
    }

    pub fn erase(&self, user: u64) -> rusqlite::Result<()> {
        let mut connection = self.lock();
        let change = connection.transaction()?;
        change.execute("DELETE FROM settings WHERE user = ?1", [user as i64])?;
        change.execute("DELETE FROM secrets WHERE user = ?1", [user as i64])?;
        change.commit()
    }
}

fn hash(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

#[cfg(test)]
pub fn base64(bytes: &[u8]) -> String {
    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let word = chunk.iter().fold(0u32, |word, &byte| word << 8 | u32::from(byte)) << (8 * (3 - chunk.len()));
            (0..4).map(move |at| match at <= chunk.len() {
                true => ALPHABET[(word >> (18 - 6 * at)) as usize & 63] as char,
                false => '=',
            })
        })
        .collect()
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    if text.len() > 256 {
        return None;
    }
    let (mut word, mut bits, mut out) = (0u32, 0, Vec::new());
    for byte in text.bytes() {
        word = word << 6 | ALPHABET.iter().position(|&letter| letter == byte)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((word >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_reads_back() {
        for text in ["", "a", "ab", "abc", "secret:848339671629299742"] {
            assert_eq!(unbase64(&base64(text.as_bytes())).unwrap(), text.as_bytes());
        }
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(unbase64("a b"), None);
    }

    #[test]
    fn the_newest_secrets_work_and_none_is_stored_in_the_clear() {
        let store = Store::open(":memory:").unwrap();
        let secrets: Vec<String> = (0..12).map(|at| store.issue(7, at).unwrap()).collect();
        let works = |secret: &str| store.user(&base64(format!("{secret}:7").as_bytes())).unwrap() == Some(7);
        assert_eq!(
            secrets.iter().filter(|secret| works(secret)).count(),
            MOST_SECRETS as usize
        );
        assert!(!works(&secrets[0]) && works(&secrets[11]));
        let stored: Vec<u8> = store
            .lock()
            .query_row("SELECT hash FROM secrets ORDER BY created DESC LIMIT 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(stored, hash(&secrets[11]));
    }
}
