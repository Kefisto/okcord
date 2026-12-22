//! The words of a name. A plugin is told once about every name that is drawn and can answer with others, which are
//! drawn from then on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::row::Row;
use crate::api::SharedString;
use crate::api::styles::parse_css_color;
use crate::components::gpui::allocate;
use crate::patches::better_activities::{self, Child};
use crate::plugins::natives;

const MOST_LABELS: usize = 8192;
const MOST_TEXT: usize = 512;
const MOST_PARTS: usize = 8;
/// The counts in front of the text of an `Arc<str>`.
const ARC_TEXT: usize = 16;
const NORMAL: f32 = 400.0;

pub(super) const CHAT: u8 = 1;
pub(super) const MENTIONS: u8 = 2;
const MEMBERS: u8 = 4;

static PLACES: AtomicU8 = AtomicU8::new(0);
static LABELS: Mutex<Option<HashMap<Key, Option<Arc<Label>>>>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    /// 0 in a direct message.
    guild: u64,
    user: u64,
    /// As Phoenix shows it.
    name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Label {
    pub name: String,
    rest: Vec<Part>,
    /// Mentions come without their @.
    no_at_sign: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Part {
    text: String,
    color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Color {
    Fixed([f32; 4]),
    /// The name's own color, this much lighter or darker.
    Name(f32),
}

impl Label {
    fn parse(label: &Value) -> Option<Label> {
        let text = |value: &Value| value.as_str().filter(|text| text.len() <= MOST_TEXT).map(str::to_owned);
        Some(Label {
            name: text(&label["name"])?,
            rest: label["rest"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MOST_PARTS)
                .filter_map(|part| {
                    Some(Part {
                        text: text(&part["text"])?,
                        color: match part["color"].as_str().and_then(parse_css_color) {
                            Some((color, _)) => Color::Fixed(color),
                            None => Color::Name(part["brightness"].as_f64().unwrap_or(0.0) as f32 / 100.0),
                        },
                    })
                })
                .collect(),
            no_at_sign: label["noAtSign"] == true,
        })
    }

    pub(super) fn mention_prefix(&self) -> &'static str {
        if self.no_at_sign { "" } else { "@" }
    }

    /// All of it in one line.
    pub(super) fn text(&self) -> String {
        let mut text = self.name.clone();
        for part in &self.rest {
            text.push_str(&part.text);
        }
        text
    }

    /// The name Phoenix built with the other parts behind it.
    ///
    /// # Safety
    ///
    /// `name` is an owned element, which the line takes over.
    pub(super) unsafe fn behind(&self, name: usize, color: Option<[f32; 4]>) -> usize {
        let Some(native) = better_activities::native().filter(|_| name != 0 && !self.rest.is_empty()) else {
            return name;
        };
        // SAFETY: the caller's promise, and every other element is built here.
        unsafe {
            let mut line = native.push_element(native.line(0.0), name);
            for part in &self.rest {
                let shown = native.styled(native.line(0.0), |style| {
                    style.put(style.layout.font_weight, 1u32);
                    style.put(style.layout.font_weight + 4, NORMAL);
                    if let Some(color) = part.color.over(color) {
                        style.put(style.layout.text_color, 1u32);
                        style.put(style.layout.text_color + 4, color);
                    }
                });
                line = native.push_element(line, native.push(shown, &Child::text(SharedString::owned(&part.text))));
            }
            line
        }
    }
}

impl Color {
    fn over(self, name: Option<[f32; 4]>) -> Option<[f32; 4]> {
        match self {
            Color::Fixed(color) => Some(color),
            Color::Name(more) => name.map(|[h, s, l, a]| [h, s, (l * (1.0 + more)).clamp(0.0, 1.0), a]),
        }
    }
}

/// What to show for a name, once a plugin said so.
pub(super) fn label(place: u8, guild: u64, user: u64, name: &str, row: Option<Row>) -> Option<Arc<Label>> {
    if PLACES.load(Ordering::Relaxed) & place == 0 || user == 0 || name.is_empty() || name.len() > MOST_TEXT {
        return None;
    }
    let key = Key {
        guild,
        user,
        name: name.to_owned(),
    };
    let mut labels = LABELS.lock().unwrap_or_else(|error| error.into_inner());
    let labels = labels.get_or_insert_default();
    if let Some(label) = labels.get(&key) {
        return label.clone();
    }
    if labels.len() >= MOST_LABELS {
        labels.clear();
    }
    labels.insert(key, None);
    let id = |id: u64| (id != 0).then(|| id.to_string());
    crate::bridge::dispatch_event(
        "equicord:name-shown",
        json!({
            "guildId": id(guild),
            "userId": user.to_string(),
            "name": name,
            "channelId": row.map(|row| row.channel.to_string()),
            "messageId": row.map(|row| row.message.to_string()),
        }),
    );
    None
}

/// The first part of a member's label, for a row with place for one name.
pub(crate) fn member_name(guild: u64, user: u64, name: &str) -> Option<String> {
    label(MEMBERS, guild, user, name, None)
        .map(|label| label.name.clone())
        .filter(|label| label != name)
}

/// The text of the `Arc<str>` at `at`.
///
/// # Safety
///
/// `at` and `len` are a live `Arc<str>`.
pub(super) unsafe fn arc_text<'a>(at: usize, len: usize) -> Option<&'a str> {
    if at < 0x10000 || len > MOST_TEXT {
        return None;
    }
    // SAFETY: the caller's promise.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts((at + ARC_TEXT) as *const u8, len) }).ok()
}

/// `text` as an `Arc<str>` Phoenix can take over, in place of the one at `replaced`.
///
/// # Safety
///
/// `replaced` is a live `Arc<str>` the caller owns and gives up.
pub(super) unsafe fn arc_instead(replaced: usize, text: &str) -> Option<(usize, usize)> {
    // SAFETY: a fresh allocation of Phoenix's, laid out as the `Arc<str>` it frees, and the caller's promise. Without
    // another owner the replaced text leaks.
    unsafe {
        let arc = allocate(8, (ARC_TEXT + text.len()).next_multiple_of(8));
        if arc.is_null() {
            return None;
        }
        arc.cast::<[usize; 2]>().write([1, 1]);
        arc.add(ARC_TEXT).copy_from_nonoverlapping(text.as_ptr(), text.len());
        AtomicUsize::from_ptr(replaced as *mut usize).fetch_sub(1, Ordering::Release);
        Some((arc as usize, text.len()))
    }
}

fn redraw() {
    crate::plugin_api::message_decorations::request_redraw();
    crate::plugin_api::member_list_decorators::refresh(None);
}

pub(super) fn install() {
    natives::register("watchNames", |args| {
        let place = |name: &str, bit: u8| if args[0][name] == true { bit } else { 0 };
        let places = place("messages", CHAT) | place("mentions", MENTIONS) | place("memberList", MEMBERS);
        *LABELS.lock().unwrap_or_else(|error| error.into_inner()) = None;
        PLACES.store(places, Ordering::Relaxed);
        redraw();
        Ok(Value::Null)
    });
    natives::register("setNameLabel", |args| {
        let user = super::id(&args[1]).ok_or("setNameLabel: argument 2 is not a Discord id")?;
        let name = args[2].as_str().ok_or("setNameLabel: argument 3 is not a string")?;
        let label = Label::parse(&args[3]).ok_or("setNameLabel: argument 4 is not a label")?;
        LABELS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_or_insert_default()
            .insert(
                Key {
                    guild: super::id(&args[0]).unwrap_or(0),
                    user,
                    name: name.to_owned(),
                },
                Some(Arc::new(label)),
            );
        redraw();
        Ok(Value::Null)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_keeps_its_parts_and_their_colors() {
        let label = Label::parse(&json!({
            "name": "nobody",
            "rest": [{ "text": " [Nobody]", "brightness": -50 }, { "text": " (@nobody)", "color": "#ff0000" }, {}],
        }))
        .unwrap();
        assert_eq!(label.text(), "nobody [Nobody] (@nobody)");
        let blue = Some([0.5, 1.0, 0.6, 1.0]);
        assert_eq!(label.rest[0].color.over(blue), Some([0.5, 1.0, 0.3, 1.0]));
        assert_eq!(label.rest[0].color.over(None), None);
        assert_eq!(label.rest[1].color.over(blue), Some([0.0, 1.0, 0.5, 1.0]));
        assert_eq!(Label::parse(&json!({ "rest": [] })), None);
    }

    #[test]
    fn the_text_of_an_arc_is_read_behind_its_counts() {
        let arc: Arc<str> = Arc::from("nobody");
        let text = arc.as_ptr() as usize - ARC_TEXT;
        // SAFETY: a live `Arc<str>`.
        unsafe {
            assert_eq!(arc_text(text, arc.len()), Some("nobody"));
            assert_eq!(arc_text(0, 6), None);
        }
    }
}
