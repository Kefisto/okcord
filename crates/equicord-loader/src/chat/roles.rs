//! The color of a member's highest colored role. Phoenix hands it over with every name it draws, so those are kept.
//! Members it did not draw yet come from the roles the gateway sends along with their events, and so do the avatars
//! members have on one server only.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::api::gateway::{self, Owner};

const MOST_MEMBERS: usize = 20_000;
const ROLES_LAST: Duration = Duration::from_secs(30);
const EVENTS: [&str; 9] = [
    "MESSAGE_CREATE",
    "TYPING_START",
    "MESSAGE_REACTION_ADD",
    "VOICE_STATE_UPDATE",
    "GUILD_MEMBER_ADD",
    "GUILD_MEMBER_UPDATE",
    "GUILD_MEMBERS_CHUNK",
    "GUILD_MEMBER_LIST_UPDATE",
    "GUILD_ROLE_UPDATE",
];

static WATCHING: AtomicBool = AtomicBool::new(false);
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

#[derive(Default)]
struct Known {
    /// What Phoenix drew a member's name in, by guild and user.
    drawn: HashMap<(u64, u64), Option<[f32; 4]>>,
    members: HashMap<(u64, u64), Vec<u64>>,
    /// The avatars members have on one server only.
    avatars: HashMap<(u64, u64), String>,
    guilds: HashMap<u64, (Instant, HashMap<u64, Role>)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Role {
    position: i64,
    color: u32,
}

fn with<R>(known: impl FnOnce(&mut Known) -> R) -> R {
    known(
        KNOWN
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_or_insert_default(),
    )
}

fn id(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}

/// Reads members out of gateway events from now on, for the plugins that color names.
pub(super) fn watch() {
    static ONCE: Once = Once::new();
    WATCHING.store(true, Ordering::Relaxed);
    ONCE.call_once(|| {
        let owner = Owner::new();
        for event in EVENTS {
            gateway::before(owner, event, |event, data| {
                if WATCHING.load(Ordering::Relaxed)
                    && let Ok(data) = serde_json::from_str::<Value>(data)
                {
                    with(|known| known.learn(event, &data));
                }
                gateway::Verdict::Pass
            });
        }
    });
}

impl Known {
    fn learn(&mut self, event: &str, data: &Value) {
        let guild = id(&data["guild_id"]);
        match (event, guild) {
            ("GUILD_ROLE_UPDATE", Some(guild)) => {
                self.guilds.remove(&guild);
                self.drawn.retain(|&(of, _), _| of != guild);
            }
            ("MESSAGE_CREATE", Some(guild)) => self.member(guild, id(&data["author"]["id"]), &data["member"]),
            ("GUILD_MEMBERS_CHUNK", Some(guild)) => {
                for member in data["members"].as_array().into_iter().flatten() {
                    self.member(guild, None, member);
                }
            }
            ("GUILD_MEMBER_LIST_UPDATE", Some(guild)) => {
                for op in data["ops"].as_array().into_iter().flatten() {
                    let items = op["items"].as_array().into_iter().flatten();
                    for item in items.chain(std::iter::once(&op["item"])) {
                        self.member(guild, None, &item["member"]);
                    }
                }
            }
            ("GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE", Some(guild)) => {
                if let Some(user) = id(&data["user"]["id"]) {
                    self.drawn.remove(&(guild, user));
                }
                self.member(guild, None, data);
            }
            (_, Some(guild)) => self.member(guild, id(&data["user_id"]), &data["member"]),
            (_, None) => {}
        }
    }

    fn member(&mut self, guild: u64, user: Option<u64>, member: &Value) {
        let (Some(user), Some(roles)) = (user.or_else(|| id(&member["user"]["id"])), member["roles"].as_array()) else {
            return;
        };
        if self.members.len() >= MOST_MEMBERS {
            self.members.clear();
            self.avatars.clear();
        }
        match member["avatar"].as_str() {
            Some(avatar) => _ = self.avatars.insert((guild, user), avatar.to_owned()),
            None if member.get("avatar").is_some() => _ = self.avatars.remove(&(guild, user)),
            None => {}
        }
        self.members
            .insert((guild, user), roles.iter().filter_map(id).collect());
    }

    fn color(&mut self, guild: u64, user: u64, load: impl FnOnce() -> Value) -> Option<[f32; 4]> {
        if let Some(&drawn) = self.drawn.get(&(guild, user)) {
            return drawn;
        }
        let member = self.members.get(&(guild, user))?;
        let fresh = |(at, _): &(Instant, _)| at.elapsed() < ROLES_LAST;
        if !self.guilds.get(&guild).is_some_and(fresh) {
            self.guilds.insert(guild, (Instant::now(), roles_of(&load())));
        }
        top_color(&self.guilds.get(&guild)?.1, member).map(super::hsla)
    }
}

fn roles_of(guild: &Value) -> HashMap<u64, Role> {
    guild["roles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|role| {
            let color = role["color"].as_u64().filter(|&color| color != 0)? as u32;
            let position = role["position"].as_i64().unwrap_or(0);
            Some((id(&role["id"])?, Role { position, color }))
        })
        .collect()
}

// The highest role wins, and of two on one position the older one, whose id is lower.
fn top_color(roles: &HashMap<u64, Role>, member: &[u64]) -> Option<u32> {
    member
        .iter()
        .filter_map(|id| Some((roles.get(id)?, id)))
        .max_by_key(|(role, id)| (role.position, std::cmp::Reverse(**id)))
        .map(|(role, _)| role.color)
}

pub(super) fn drawn(guild: u64, user: u64, color: Option<[f32; 4]>) {
    if guild == 0 || !WATCHING.load(Ordering::Relaxed) {
        return;
    }
    with(|known| {
        if known.drawn.len() >= MOST_MEMBERS {
            known.drawn.clear();
        }
        known.drawn.insert((guild, user), color);
    });
}

pub(super) fn member_color(guild: u64, user: u64) -> Option<[f32; 4]> {
    if guild == 0 {
        return None;
    }
    with(|known| {
        known.color(guild, user, || {
            crate::api::state::query("guild", &guild.to_string(), "")
        })
    })
}

/// The avatar a member has on this server only.
pub(super) fn member_avatar(guild: u64, user: u64) -> Option<String> {
    with(|known| known.avatars.get(&(guild, user)).cloned())
}

/// The color of a role itself.
pub(super) fn role_color(guild: u64, role: u64) -> Option<[f32; 4]> {
    with(|known| {
        let fresh = |(at, _): &(Instant, _)| at.elapsed() < ROLES_LAST;
        if !known.guilds.get(&guild).is_some_and(fresh) {
            let roles = roles_of(&crate::api::state::query("guild", &guild.to_string(), ""));
            known.guilds.insert(guild, (Instant::now(), roles));
        }
        known
            .guilds
            .get(&guild)?
            .1
            .get(&role)
            .map(|role| super::hsla(role.color))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_highest_colored_role_names_the_color_until_phoenix_draws_another() {
        let mut known = Known::default();
        let guild = || {
            json!({ "roles": [
                { "id": "10", "position": 1, "color": 0xff0000 },
                { "id": "11", "position": 9, "color": 0 },
                { "id": "12", "position": 4, "color": 0x00ff00 },
                { "id": "13", "position": 4, "color": 0x0000ff },
            ] })
        };
        known.learn(
            "MESSAGE_CREATE",
            &json!({ "guild_id": "5", "author": { "id": "7" }, "member": { "roles": ["10", "11", "13", "12"] } }),
        );
        assert_eq!(known.color(5, 7, guild), Some(crate::chat::hsla(0x00ff00)));
        assert_eq!(known.color(5, 8, guild), None);
        known.drawn.insert((5, 7), None);
        assert_eq!(known.color(5, 7, guild), None);
        known.learn(
            "GUILD_MEMBER_UPDATE",
            &json!({ "guild_id": "5", "user": { "id": "7" }, "roles": ["10"] }),
        );
        assert_eq!(known.color(5, 7, guild), Some(crate::chat::hsla(0xff0000)));
    }

    #[test]
    fn a_member_list_names_its_members() {
        let mut known = Known::default();
        known.learn(
            "GUILD_MEMBER_LIST_UPDATE",
            &json!({ "guild_id": "5", "ops": [
                { "op": "SYNC", "items": [{ "group": { "id": "10" } }, { "member": { "user": { "id": "7" }, "roles": ["10"], "avatar": "ab" } }] },
                { "op": "UPDATE", "item": { "member": { "user": { "id": "8" }, "roles": [] } } },
            ] }),
        );
        assert_eq!(known.members[&(5, 7)], [10]);
        assert!(known.members[&(5, 8)].is_empty());
        assert_eq!(known.avatars[&(5, 7)], "ab");
        assert_eq!(known.avatars.len(), 1);
    }
}
