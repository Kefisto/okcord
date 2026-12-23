// Cached Discord user settings populated from Gateway READY / USER_SETTINGS_UPDATE
// / USER_SETTINGS_PROTO_UPDATE, mirroring original Equicord's @api/UserSettings. Phoenix asks for a READY without the
// proto and gets it by a request of its own, so then we do too.

mod proto;

use std::sync::RwLock;

use serde_json::{Map, Value, json};

use crate::api::local_net::base64_encode;
use crate::bridge::b64_decode;

#[derive(Default)]
struct UserSettingsState {
    settings: Map<String, Value>,
    proto: Option<String>,
}

const UPDATE: &str = "USER_SETTINGS_PROTO_UPDATE";

static STATE: RwLock<Option<UserSettingsState>> = RwLock::new(None);

fn with_mut(f: impl FnOnce(&mut UserSettingsState)) {
    if let Ok(mut guard) = STATE.write() {
        let state = guard.get_or_insert_with(UserSettingsState::default);
        f(state);
    }
}

pub fn ingest(event: &str, data: &Value) {
    match event {
        "READY" => {
            let proto = data.get("user_settings_proto").and_then(Value::as_str);
            with_mut(|s| {
                if let Some(obj) = data.get("user_settings").and_then(Value::as_object) {
                    s.settings = obj.clone();
                }
                s.proto = proto.map(str::to_owned);
            });
            if proto.is_none() && cfg!(not(test)) {
                load(3);
            }
        }
        "USER_SETTINGS_UPDATE" => {
            if let Some(obj) = data.as_object() {
                with_mut(|s| {
                    for (k, v) in obj {
                        s.settings.insert(k.clone(), v.clone());
                    }
                });
            }
        }
        UPDATE => {
            let settings = data.get("settings").unwrap_or(data);
            if settings.get("type").and_then(Value::as_u64).is_some_and(|t| t != 1) {
                return;
            }
            if let Some(proto) = settings.get("proto").and_then(Value::as_str) {
                with_mut(|s| {
                    let merged = data["partial"]
                        .as_bool()
                        .unwrap_or_default()
                        .then(|| proto::merge(&b64_decode(s.proto.as_deref().unwrap_or_default()), &b64_decode(proto)))
                        .flatten();
                    s.proto = Some(merged.map_or_else(|| proto.to_owned(), |bytes| base64_encode(&bytes)));
                });
            }
        }
        _ => {}
    }
}

/// Asks Discord for the settings and hands them on as the update that a change on another device sends.
fn load(tries: u32) {
    const REQUEST: &str = r#"{"method":"GET","path":"/users/@me/settings-proto/1"}"#;
    crate::api::rest::send(REQUEST, move |reply| {
        let update = reply.map(|reply| loaded(reply.status, &reply.text));
        match update {
            Ok(Some(update)) => {
                crate::api::state::ingest(UPDATE, &update.to_string());
                crate::bridge::dispatch_event(UPDATE, update);
            }
            Err(_) if tries > 1 => {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    load(tries - 1);
                });
            }
            Ok(None) => crate::log("user settings: Discord did not send them"),
            Err(error) => crate::log(&format!("user settings: {error}")),
        }
    });
}

fn loaded(status: u16, body: &str) -> Option<Value> {
    if status != 200 {
        return None;
    }
    let reply: Value = serde_json::from_str(body).ok()?;
    let proto = reply["settings"].as_str()?;
    Some(json!({ "settings": { "type": 1, "proto": proto }, "partial": false }))
}

pub fn apply_local_patch(patch: &Value) {
    if let Some(obj) = patch.as_object() {
        with_mut(|s| {
            for (k, v) in obj {
                s.settings.insert(k.clone(), v.clone());
            }
        });
    }
}

pub fn get(key: &str) -> Value {
    STATE
        .read()
        .ok()
        .and_then(|g| g.as_ref().and_then(|s| s.settings.get(key).cloned()))
        .unwrap_or(Value::Null)
}

pub fn get_all() -> Value {
    let map = STATE
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.settings.clone()))
        .unwrap_or_default();
    Value::Object(map)
}

pub fn get_proto() -> Value {
    STATE
        .read()
        .ok()
        .and_then(|g| g.as_ref().and_then(|s| s.proto.clone()))
        .map(Value::String)
        .unwrap_or(Value::Null)
}

pub fn definitions() -> Value {
    Value::Array(proto::list())
}

pub fn get_setting(group: &str, name: &str) -> Value {
    let proto = get_proto();
    proto::get(&b64_decode(proto.as_str().unwrap_or_default()), group, name).unwrap_or_default()
}

pub fn update_setting(group: &str, name: &str, value: &Value) -> Value {
    let mut result = json!({ "error": "User settings are not loaded yet" });
    with_mut(|s| {
        let Some(proto) = &s.proto else { return };
        let Some((next, patch)) = proto::set(&b64_decode(proto), group, name, value) else {
            result = json!({ "error": format!("Unknown user setting {group}.{name}") });
            return;
        };
        result = json!({ "settings": base64_encode(&patch) });
        s.proto = Some(base64_encode(&next));
    });
    result
}

#[cfg(test)]
pub fn reset() {
    if let Ok(mut guard) = STATE.write() {
        *guard = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_with_the_settings_is_a_whole_update() {
        let update = loaded(200, r#"{"settings":"WgoKCAoGb25saW5l"}"#).unwrap();
        assert_eq!(update["settings"], json!({ "type": 1, "proto": "WgoKCAoGb25saW5l" }));
        assert_eq!(update["partial"], false);
        assert_eq!(loaded(401, r#"{"settings":"WgoKCAoGb25saW5l"}"#), None);
        assert_eq!(loaded(200, "{}"), None);
    }
}
