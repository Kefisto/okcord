//! Closes a running Discord Phoenix, which holds its files open, and starts it again. Processes are told apart by the
//! folder of their program, since the old client is a `Discord.exe` as well.

use std::ffi::{OsString, c_void};
use std::fmt;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type Handle = *mut c_void;

const SNAPSHOT_PROCESSES: u32 = 0x2;
const TERMINATE: u32 = 0x1;
const QUERY_LIMITED: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const LONGEST_PATH: usize = 0x8000;
/// How long all of Discord may take to be gone, and at least each process of it.
const PATIENCE: Duration = Duration::from_secs(10);
const EACH: Duration = Duration::from_secs(2);

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    process_id: u32,
    default_heap: usize,
    module_id: u32,
    threads: u32,
    parent_id: u32,
    priority: i32,
    flags: u32,
    file: [u16; 260],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ProcessEntry>() == 568);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> Handle;
    fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> Handle;
    fn QueryFullProcessImageNameW(process: Handle, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn TerminateProcess(process: Handle, code: u32) -> i32;
    fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
}

/// A process of Discord that stays.
#[derive(Debug)]
pub struct NotClosed {
    process: u32,
    reason: io::Error,
    /// Whether others were closed already, so that Discord may be gone for the user.
    pub partly: bool,
}

impl fmt::Display for NotClosed {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "could not close Discord Phoenix (pid {}, {})",
            self.process, self.reason
        )
    }
}

fn process_ids() -> io::Result<Vec<u32>> {
    // SAFETY: a snapshot takes no pointers, and a valid handle has no other owner.
    let snapshot = unsafe {
        let snapshot = CreateToolhelp32Snapshot(SNAPSHOT_PROCESSES, 0);
        if snapshot as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(snapshot)
    };
    // SAFETY: an entry is plain numbers.
    let mut entry: ProcessEntry = unsafe { std::mem::zeroed() };
    entry.size = size_of::<ProcessEntry>() as u32;
    let mut ids = Vec::new();
    // SAFETY: the snapshot is open and the entry says how large it is.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        ids.push(entry.process_id);
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    Ok(ids)
}

fn open(process: u32, access: u32) -> io::Result<OwnedHandle> {
    // SAFETY: takes no pointers, and a handle it returns has no other owner.
    unsafe {
        let handle = OpenProcess(access, 0, process);
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

fn program(process: &OwnedHandle) -> Option<PathBuf> {
    let mut name = vec![0u16; LONGEST_PATH];
    let mut len = name.len() as u32;
    // SAFETY: the handle is open, and the buffer has `len` units.
    let found = unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, name.as_mut_ptr(), &mut len) };
    (found != 0).then(|| PathBuf::from(OsString::from_wide(&name[..len as usize])))
}

/// The folders Phoenix can run from: `app`, and next to the one of a version those of others, as an update leaves the
/// old version running.
fn folders(app: &Path) -> Vec<PathBuf> {
    let is_version = |path: &Path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.to_ascii_lowercase().starts_with("phoenix-")
    };
    let versions = app
        .parent()
        .filter(|_| is_version(app))
        .and_then(|parent| std::fs::read_dir(parent).ok());
    let mut folders: Vec<PathBuf> = versions
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_version(path))
        .collect();
    folders.push(app.to_owned());
    folders
        .iter()
        .filter_map(|folder| std::fs::canonicalize(folder).ok())
        .collect()
}

fn runs_from(folders: &[PathBuf], program: &Path) -> bool {
    let lower = |path: &Path| PathBuf::from(path.as_os_str().to_ascii_lowercase());
    // The file of a running program can be renamed, its folder is still the same then.
    let program = std::fs::canonicalize(program).or_else(|_| {
        let folder = std::fs::canonicalize(program.parent().unwrap_or(program))?;
        io::Result::Ok(folder.join(program.file_name().unwrap_or_default()))
    });
    program.is_ok_and(|program| folders.iter().any(|folder| lower(&program).starts_with(lower(folder))))
}

/// The processes that run from `folders`, and with a reason instead of the right to end it one that is out of reach.
fn processes_in(folders: &[PathBuf]) -> io::Result<Vec<(u32, OwnedHandle, Option<io::Error>)>> {
    let mut found = Vec::new();
    for id in process_ids()? {
        if id == std::process::id() {
            continue;
        }
        // The handle that names the program is the one that ends it, so a reused id cannot hit another process.
        let (process, refused) = match open(id, QUERY_LIMITED | TERMINATE | SYNCHRONIZE) {
            Ok(process) => (process, None),
            Err(err) => match open(id, QUERY_LIMITED) {
                Ok(process) => (process, Some(err)),
                Err(_) => continue,
            },
        };
        if program(&process).is_some_and(|program| runs_from(folders, &program)) {
            found.push((id, process, refused));
        }
    }
    Ok(found)
}

pub fn runs(app: &Path) -> bool {
    processes_in(&folders(app)).is_ok_and(|found| !found.is_empty())
}

/// Closes every process that runs from `app`. Says whether there was one.
pub fn close(app: &Path) -> Result<bool, NotClosed> {
    let folders = folders(app);
    let mut deadline = None;
    let mut partly = false;
    // A process can start another one while they are closed.
    loop {
        let found = processes_in(&folders).map_err(|reason| NotClosed {
            process: 0,
            reason,
            partly,
        })?;
        if found.is_empty() {
            return Ok(partly);
        }
        let deadline = *deadline.get_or_insert_with(|| Instant::now() + PATIENCE);
        let mut again = found[0].0;
        for (id, process, refused) in found {
            let stays = |reason, partly| NotClosed {
                process: id,
                reason,
                partly,
            };
            if let Some(reason) = refused {
                return Err(stays(reason, partly));
            }
            // SAFETY: the handle is open with the right to end the process.
            let ended = unsafe { TerminateProcess(process.as_raw_handle(), 0) } != 0;
            let refusal = io::Error::last_os_error();
            let left = deadline.saturating_duration_since(Instant::now()).max(EACH);
            // Ending one that is about to end by itself is refused, so only waiting tells.
            // SAFETY: the handle is open with the right to wait for it.
            let gone = unsafe { WaitForSingleObject(process.as_raw_handle(), left.as_millis() as u32) } == 0;
            if !gone {
                let reason = if ended { io::ErrorKind::TimedOut.into() } else { refusal };
                return Err(stays(reason, partly));
            }
            partly = true;
            again = id;
        }
        if Instant::now() >= deadline {
            return Err(NotClosed {
                process: again,
                reason: io::Error::other("it starts again"),
                partly,
            });
        }
    }
}

/// Starts Discord the way a double click does, so not as an administrator when the installer is one.
pub fn start(exe: &Path) -> io::Result<()> {
    Command::new("explorer.exe")
        .arg(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("okcord-running-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// This test program under another name, which only waits.
    fn wait_in(folder: &Path) -> std::process::Child {
        std::fs::create_dir_all(folder).unwrap();
        let program = folder.join("Discord.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        Command::new(program)
            .args(["--exact", "running::tests::waits_when_asked", "--ignored"])
            .env("OKCORD_TEST_WAITS", "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    #[ignore = "only a program for the other tests"]
    fn waits_when_asked() {
        if std::env::var_os("OKCORD_TEST_WAITS").is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    #[test]
    fn closes_every_phoenix_and_leaves_the_old_client_alone() {
        let root = scratch("close");
        let app = root.join("phoenix-2.0.2");
        let mut new = wait_in(&app);
        let mut older = wait_in(&root.join("phoenix-2.0.1"));
        let mut old_client = wait_in(&root.join("app-1.0.9"));
        assert!(runs(&app));
        assert!(close(&app).unwrap());
        assert!(new.try_wait().unwrap().is_some());
        assert!(older.try_wait().unwrap().is_some());
        assert!(old_client.try_wait().unwrap().is_none());
        assert!(!close(&app).unwrap());
        old_client.kill().unwrap();
        old_client.wait().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_folder_that_only_starts_alike_is_another_one() {
        let root = scratch("alike");
        let (app, other) = (root.join("app"), root.join("app-1.0.9"));
        for folder in [&app, &other] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("Discord.exe"), "").unwrap();
        }
        let folders = folders(&app);
        assert_eq!(folders.len(), 1);
        assert!(runs_from(&folders, &app.join("discord.EXE")));
        assert!(runs_from(&folders, &app.join("renamed.exe")));
        assert!(!runs_from(&folders, &other.join("Discord.exe")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
