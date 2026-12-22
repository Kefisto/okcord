// Every address Phoenix hands to the system goes through the opener middle_click_tweaks.rs hooks. Plugins are asked
// first with an "equicord:open-url" event and can send it elsewhere or keep it. Addresses a plugin opens itself are
// not asked about again.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};

use crate::api::gateway::{self, Verdict};

const LONGEST_URL: usize = 16_384;
const MOST_OWN: usize = 32;

static OWN: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Open,
    Block,
    Replace(String),
}

/// Lets the next opening of `url` pass without asking plugins.
pub fn expect_own(url: &str) {
    let mut own = OWN.lock().unwrap_or_else(PoisonError::into_inner);
    if own.len() >= MOST_OWN {
        own.pop_front();
    }
    own.push_back(url.to_owned());
}

fn is_own(url: &str) -> bool {
    let mut own = OWN.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(at) = own.iter().position(|kept| kept == url) else {
        return false;
    };
    own.remove(at);
    true
}

pub fn route(url: &str) -> Route {
    if url.is_empty() || url.len() > LONGEST_URL || is_own(url) {
        return Route::Open;
    }
    match gateway::local("equicord:open-url", json!({ "url": url }).to_string()) {
        Some(Verdict::Drop) => Route::Block,
        Some(Verdict::Replace(data)) => {
            let next = serde_json::from_str::<Value>(&data)
                .ok()
                .and_then(|data| data["url"].as_str().map(str::to_owned));
            match next {
                Some(next) if next != url && crate::plugins::natives::opens(&next) => Route::Replace(next),
                _ => Route::Open,
            }
        }
        Some(Verdict::Pass) | None => Route::Open,
    }
}

/// Opens an address a plugin shows as a link the way a link of Phoenix's own opens, plugins included.
pub fn open_link(args: &Value) -> Result<Value, String> {
    let url = args[0]
        .as_str()
        .ok_or("openLink expects a URL string")?
        .trim()
        .to_owned();
    if !crate::plugins::natives::opens(&url) {
        return Err("openLink requires a URL with an allowed scheme".to_owned());
    }
    // The plugins that are asked answer on the thread this is called on.
    std::thread::spawn(move || {
        let url = match route(&url) {
            Route::Block => return,
            Route::Replace(next) => next,
            Route::Open => url,
        };
        if let Err(error) = crate::plugins::natives::call("openExternal", &json!([url])) {
            crate::log(&format!("open_url: {error}"));
        }
    });
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_a_plugin_opens_passes_once() {
        expect_own("https://example.org/own");
        assert!(is_own("https://example.org/own"));
        assert!(!is_own("https://example.org/own"));
        assert_eq!(route(""), Route::Open);
    }

    #[test]
    fn a_link_goes_where_a_plugin_sends_it() {
        let id = gateway::before(gateway::Owner::new(), "equicord:open-url", |_, data| {
            if data.contains("https://example.org/kept") {
                Verdict::Drop
            } else if data.contains("https://example.org/moved") {
                Verdict::Replace(r#"{"url":"steam://openurl/https://example.org/moved"}"#.to_owned())
            } else {
                Verdict::Pass
            }
        });
        assert_eq!(route("https://example.org/kept"), Route::Block);
        assert_eq!(
            route("https://example.org/moved"),
            Route::Replace("steam://openurl/https://example.org/moved".to_owned())
        );
        assert_eq!(route("https://example.org/other"), Route::Open);
        gateway::remove(id);
        assert!(open_link(&json!(["file:///c:/a.exe"])).is_err());
    }
}
