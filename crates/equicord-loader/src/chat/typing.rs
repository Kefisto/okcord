//! The line that says who is typing. Phoenix splits its text into parts, the names bold, and builds one text element
//! from them. The hook builds the line itself when it knows a name, with an avatar in front of the name and its color.
//!
//! The builder was found by PhoeCord (GPL-3.0-or-later).

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

use super::names;
use crate::api::SharedString;
use crate::patches::better_activities::{self, Child};
use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Operand};

const ARGUMENTS: usize = 4;
const MOST_PARTS: usize = 16;
const MOST_CHANNELS: usize = 256;
const MOST_NAME: usize = 256;
const MOST_TEXT: usize = 4096;
const AVATAR: f32 = 16.0;
const BOLD: f32 = 600.0;

static TRAMPOLINES: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static TYPERS: Mutex<Option<HashMap<u64, Line>>> = Mutex::new(None);

/// One piece of Phoenix's text, a `String` and whether it is bold.
#[repr(C)]
struct Part {
    capacity: usize,
    text: *const u8,
    len: usize,
    bold: u8,
}

impl Part {
    /// A part that borrows `text`, for a builder that only reads it.
    fn of(text: &str, bold: bool) -> Part {
        Part {
            capacity: text.len(),
            text: text.as_ptr(),
            len: text.len(),
            bold: bold.into(),
        }
    }

    /// # Safety
    ///
    /// The part is one of Phoenix's that lives for `'a`.
    unsafe fn text<'a>(&self) -> Option<&'a str> {
        if self.text.is_null() || self.len > MOST_TEXT {
            return None;
        }
        // SAFETY: the caller's promise.
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(self.text, self.len) }).ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    guild: u64,
    typers: Vec<Typer>,
    avatars: bool,
    colors: bool,
    /// Name this many typers where Phoenix says several people are typing.
    several: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Typer {
    user: u64,
    name: String,
    avatar: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Piece<'a> {
    /// The part of Phoenix's text at this index, as it is.
    Native(usize),
    Name(&'a Typer),
    Text(String),
}

impl Line {
    fn parse(value: &Value) -> Option<Line> {
        let typers: Vec<Typer> = value["typers"]
            .as_array()?
            .iter()
            .filter_map(|typer| {
                Some(Typer {
                    user: super::id(&typer["id"])?,
                    name: typer["name"]
                        .as_str()
                        .filter(|name| name.len() <= MOST_NAME)?
                        .to_owned(),
                    avatar: typer["avatar"]
                        .as_str()
                        .filter(|url| url.starts_with("https://cdn.discordapp.com/"))?
                        .to_owned(),
                })
            })
            .collect();
        (!typers.is_empty()).then(|| Line {
            guild: super::id(&value["guildId"]).unwrap_or(0),
            typers,
            avatars: value["avatars"] == true,
            colors: value["colors"] == true,
            several: value["several"].as_u64().unwrap_or(0) as usize,
        })
    }

    /// What to draw for Phoenix's `parts`, None when it knows none of their names.
    fn pieces(&self, parts: &[(&str, bool)]) -> Option<Vec<Piece<'_>>> {
        let named = |text: &str| self.typers.iter().find(|typer| typer.name == text);
        let names = parts.iter().filter(|(_, bold)| *bold).count();
        if names == 1
            && self.several > 0
            && self.typers.len() > 3
            && !parts.iter().any(|&(text, bold)| bold && named(text).is_some())
        {
            let shown = self.several.min(self.typers.len() - 1);
            let mut pieces = Vec::new();
            for typer in &self.typers[..shown] {
                pieces.extend([Piece::Name(typer), Piece::Text(", ".to_owned())]);
            }
            let others = self.typers.len() - shown;
            let who = if others == 1 { "other is" } else { "others are" };
            pieces.push(Piece::Text(format!("and {others} {who} typing...")));
            return Some(pieces);
        }
        let pieces: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(index, &(text, bold))| match named(text).filter(|_| bold) {
                Some(typer) => Piece::Name(typer),
                None => Piece::Native(index),
            })
            .collect();
        pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Name(_)))
            .then_some(pieces)
    }
}

type Text = extern "C-unwind" fn(*const Part, usize, usize, usize) -> usize;

/// # Safety
///
/// `parts` and `count` are the slice Phoenix hands the text builder.
unsafe fn line(original: Text, parts: *const Part, count: usize, theme: usize, flag: usize) -> Option<usize> {
    if parts.is_null() || !(1..=MOST_PARTS).contains(&count) {
        return None;
    }
    let native = better_activities::native()?;
    let channel = crate::plugin_api::extensions::live_context().channel_id;
    let line = {
        let typers = TYPERS.lock().unwrap_or_else(|error| error.into_inner());
        typers.as_ref()?.get(&channel)?.clone()
    };
    // SAFETY: the caller's promise.
    let slice = unsafe { std::slice::from_raw_parts(parts, count) };
    let texts = slice
        .iter()
        // SAFETY: the parts are live for this call, and so is their text.
        .map(|part| Some((unsafe { part.text() }?, part.bold == 1)))
        .collect::<Option<Vec<_>>>()?;
    let pieces = line.pieces(&texts)?;
    // Phoenix copies the text into its element.
    let own_text = |text: &str, bold: bool| original(&Part::of(text, bold), 1, theme, flag);
    // SAFETY: every element is owned by this call until the line takes it over, and a part is only borrowed.
    unsafe {
        let scale = native.scale();
        let mut row = native.line(0.0);
        for piece in &pieces {
            row = match piece {
                Piece::Native(index) => native.push_element(row, original(parts.add(*index), 1, theme, flag)),
                Piece::Text(text) => native.push_element(row, own_text(text, false)),
                Piece::Name(typer) => {
                    let mut name = native.line(2.0);
                    if line.avatars {
                        name = native.push_picture(name, SharedString::owned(&typer.avatar), AVATAR * scale);
                    }
                    let color = line
                        .colors
                        .then(|| names::plain_color(line.guild, typer.user))
                        .flatten();
                    name = match color {
                        Some(color) => {
                            let text = native.styled(native.line(0.0), |style| {
                                style.put(style.layout.font_weight, 1u32);
                                style.put(style.layout.font_weight + 4, BOLD);
                                style.put(style.layout.text_color, 1u32);
                                style.put(style.layout.text_color + 4, color);
                            });
                            let text = native.push(text, &Child::text(SharedString::owned(&typer.name)));
                            native.push_element(name, text)
                        }
                        None => native.push_element(name, own_text(&typer.name, true)),
                    };
                    native.push_element(row, name)
                }
            };
        }
        Some(row)
    }
}

macro_rules! text_detour {
    ($name:ident, $slot:expr) => {
        extern "C-unwind" fn $name(parts: *const Part, count: usize, theme: usize, flag: usize) -> usize {
            // SAFETY: set before the entry is patched.
            let original: Text = unsafe { std::mem::transmute(TRAMPOLINES[$slot].load(Ordering::Acquire)) };
            // SAFETY: Phoenix's own arguments.
            unsafe { line(original, parts, count, theme, flag) }.unwrap_or_else(|| original(parts, count, theme, flag))
        }
    };
}
text_detour!(first_text, 0);
text_detour!(second_text, 1);

/// Whether `function` walks 32-byte parts and gives the bold ones a weight of 600.
fn builds_text(image: &Image, function: usize) -> bool {
    let Some((start, end)) = image.function_bounds(function) else {
        return false;
    };
    let (mut weight, mut step, mut bold) = (false, false, false);
    flow::walk::<()>(image, start, end, |insn, _| {
        weight |= matches!(insn.op, Op::Store { src: Operand::Imm(value), .. } if value as u32 == BOLD.to_bits());
        step |= matches!(insn.op, Op::Add { imm: 32, .. });
        bold |= matches!(insn.op, Op::Load { mem, size: 1, .. } if mem.accessed() == 24);
        ControlFlow::Continue(())
    });
    weight && step && bold
}

fn locate(image: &Image) -> Result<Vec<usize>, String> {
    let mut builders: Vec<usize> = functions_referencing(image, b"typing-text")
        .intersection(&functions_referencing(image, b"typing-users"))
        .flat_map(|&row| image.callees(row, Callees::CALLS))
        .collect();
    builders.sort_unstable();
    builders.dedup();
    builders.retain(|&callee| builds_text(image, callee));
    match builders.len() {
        1 | 2 => Ok(builders),
        found => Err(format!("typing text builder not clear ({found} matches)")),
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let builders = locate(image)?;
    for &builder in &builders {
        arguments::forwards(image, builder, ARGUMENTS).map_err(|refusal| refusal.describe("typing text builder"))?;
    }
    let detours = [first_text as *const () as usize, second_text as *const () as usize];
    let hooks: Vec<_> = builders
        .iter()
        .zip(detours)
        .zip(&TRAMPOLINES)
        .map(|((&builder, detour), slot)| (builder, detour, slot))
        .collect();
    // SAFETY: both builders borrow the parts and return their element in a register, checked above.
    unsafe { Hook::install_all(&hooks) }.map_err(|(_, error)| error)?;
    natives::register("setTypers", |args| {
        let channel = super::id(&args[0]).ok_or("setTypers: argument 1 is not a Discord id")?;
        let mut typers = TYPERS.lock().unwrap_or_else(|error| error.into_inner());
        let typers = typers.get_or_insert_default();
        match Line::parse(&args[1]) {
            Some(line) => {
                super::roles::watch();
                if typers.len() >= MOST_CHANNELS {
                    typers.clear();
                }
                typers.insert(channel, line);
            }
            None => {
                typers.remove(&channel);
            }
        }
        Ok(Value::Null)
    });
    Ok(format!(
        "at {}",
        builders
            .iter()
            .map(|at| format!("{:#x}", at - image.base))
            .collect::<Vec<_>>()
            .join(" and ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};
    use serde_json::json;

    #[test]
    fn locates_the_typing_text_builders() {
        assert_eq!(size_of::<Part>(), 32);
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let builders = locate(&image).expect(variable);
            for &builder in &builders {
                arguments::forwards(&image, builder, ARGUMENTS)
                    .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("typing text builder")));
            }
            Pins::open(&image, "chat_typing").list("text", builders.iter().map(|&at| Address(at - image.base)));
        }
    }

    fn line_of(names: &[&str]) -> Line {
        let typers: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                json!({
                    "id": (1510000000000000001u64 + index as u64).to_string(),
                    "name": name,
                    "avatar": "https://cdn.discordapp.com/embed/avatars/0.png",
                })
            })
            .collect();
        Line::parse(&json!({ "guildId": null, "typers": typers, "avatars": true, "colors": true, "several": 2 }))
            .unwrap()
    }

    #[test]
    fn known_names_are_replaced_and_the_rest_stays_phoenixs() {
        let line = line_of(&["thororen", "nobody"]);
        let pieces = line
            .pieces(&[
                ("thororen", true),
                (" and ", false),
                ("nobody", true),
                (" are typing...", false),
            ])
            .unwrap();
        assert_eq!(
            pieces,
            [
                Piece::Name(&line.typers[0]),
                Piece::Native(1),
                Piece::Name(&line.typers[1]),
                Piece::Native(3)
            ]
        );
        assert_eq!(line.pieces(&[("someone", true), (" is typing...", false)]), None);
        assert_eq!(line.pieces(&[("nobody is typing...", false)]), None);
    }

    #[test]
    fn several_people_are_named_only_when_more_than_three_type() {
        let several = [("Several people", true), (" are typing...", false)];
        assert_eq!(line_of(&["a", "b", "c"]).pieces(&several), None);
        let line = line_of(&["a", "b", "c", "d"]);
        let pieces = line.pieces(&several).unwrap();
        assert_eq!(pieces.len(), 5);
        assert_eq!(pieces[4], Piece::Text("and 2 others are typing...".to_owned()));
    }

    #[test]
    fn an_avatar_from_elsewhere_is_refused() {
        let typer = json!({ "id": "1510000000000000001", "name": "nobody", "avatar": "https://example.com/a.png" });
        assert_eq!(Line::parse(&json!({ "typers": [typer] })), None);
    }
}
