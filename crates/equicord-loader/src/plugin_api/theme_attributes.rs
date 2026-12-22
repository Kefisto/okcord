//! ThemeAttributes: the author of a message as attributes of its `message-content-<id>` element, so a theme can write
//! `#message-content-*[data-is-self="true"]`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, PoisonError};

use crate::api::{settings_model, state};

const MESSAGE: &str = "message-content-";
const MOST_KEPT: usize = 1000;

type Attributes = BTreeMap<String, String>;

static KEPT: Mutex<Option<HashMap<u64, Attributes>>> = Mutex::new(None);

/// The attributes of an element, asked for each time one is styled.
pub(crate) fn of_element(id: &str) -> Attributes {
    let Some(message) = id.strip_prefix(MESSAGE).and_then(|id| id.parse().ok()) else {
        return Attributes::new();
    };
    if !settings_model::get_or("plugins.ThemeAttributes.enabled", false) {
        return Attributes::new();
    }
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let kept = kept.get_or_insert_default();
    if let Some(attributes) = kept.get(&message) {
        return attributes.clone();
    }
    let channel = super::extensions::live_context().channel_id;
    let Some(attributes) = of_message(channel, message) else {
        return Attributes::new();
    };
    if kept.len() >= MOST_KEPT {
        kept.clear();
    }
    kept.insert(message, attributes.clone());
    attributes
}

fn of_message(channel: u64, message: u64) -> Option<Attributes> {
    let author = state::message_author(&channel.to_string(), &message.to_string())?;
    let own = state::query("me", "", "")["id"] == author.as_str();
    let mut attributes = Attributes::from([("data-is-self".to_owned(), own.to_string())]);
    if let Some(name) = state::query("user", &author, "")["username"].as_str() {
        attributes.insert("data-author-username".to_owned(), name.to_owned());
    }
    attributes.insert("data-author-id".to_owned(), author);
    Some(attributes)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_message_tells_a_theme_who_wrote_it() {
        const CHANNEL: u64 = 234567890123456780;
        state::ingest(
            "READY",
            &json!({ "user": { "id": "848339671629299742", "username": "thororen" } }).to_string(),
        );
        for (id, author, name) in [
            ("111111111111111110", "848339671629299742", "thororen"),
            ("111111111111111120", "1", "nobody"),
        ] {
            let author = json!({ "id": author, "username": name });
            state::ingest(
                "MESSAGE_CREATE",
                &json!({ "id": id, "channel_id": CHANNEL.to_string(), "content": "hi", "author": author }).to_string(),
            );
        }
        let read = |message| {
            let attributes = of_message(CHANNEL, message).unwrap();
            ["data-author-id", "data-author-username", "data-is-self"].map(|name| attributes[name].clone())
        };
        assert_eq!(read(111111111111111110), ["848339671629299742", "thororen", "true"]);
        assert_eq!(read(111111111111111120), ["1", "nobody", "false"]);
        assert_eq!(of_message(CHANNEL, 5), None);
        assert!(of_element("message-time-text").is_empty());
    }
}
