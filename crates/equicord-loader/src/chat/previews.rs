//! The line that quotes the message a reply answers: another name in it, and a text at its end. Phoenix builds the line
//! onto the row it is handed and hands that back, so one more element goes behind its own. The name is a string of what
//! the line is built from, which it only copies.

use std::collections::{BTreeSet, HashMap};
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::{Value, json};

use super::row;
use crate::api::SharedString;
use crate::patches::better_activities::{self, Child};
use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Operand};

const ARGUMENTS: usize = 9;
const MOST_TEXTS: usize = 4096;
const MOST_TEXT: usize = 64;
const MOST_NAME: usize = 512;
const FONT_SIZE: f32 = 12.0;
const MUTED: [f32; 4] = [0.61, 0.05, 0.62, 1.0];

static PREVIEW: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
/// By the id of the reply. None for one that was asked about and has no text yet.
static TEXTS: Mutex<Option<HashMap<u64, Option<String>>>> = Mutex::new(None);

/// Where the quoted message keeps its author's name. 0 where that was not found.
static NAME: AtomicUsize = AtomicUsize::new(0);
static NAMES_ENABLED: AtomicBool = AtomicBool::new(false);
/// By the id of the reply, what is drawn in place of the name Phoenix has. None for one that was asked about.
static NAMES: Mutex<Option<ShownNames>> = Mutex::new(None);

type ShownNames = HashMap<(u64, String), Option<String>>;

/// What a `String` has for its capacity where there is none.
const NO_TEXT: usize = usize::MAX;

type Preview = extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

fn text_of(row: row::Row) -> Option<String> {
    let mut texts = TEXTS.lock().unwrap_or_else(|error| error.into_inner());
    let texts = texts.get_or_insert_default();
    if let Some(text) = texts.get(&row.message) {
        return text.clone();
    }
    if texts.len() >= MOST_TEXTS {
        texts.clear();
    }
    texts.insert(row.message, None);
    crate::bridge::dispatch_event(
        "equicord:reply-shown",
        json!({ "channelId": row.channel.to_string(), "messageId": row.message.to_string() }),
    );
    None
}

fn name_of(row: row::Row, shown: &str) -> Option<String> {
    let mut names = NAMES.lock().unwrap_or_else(|error| error.into_inner());
    let names = names.get_or_insert_default();
    let key = (row.message, shown.to_owned());
    if let Some(name) = names.get(&key) {
        return name.clone();
    }
    if names.len() >= MOST_TEXTS {
        names.clear();
    }
    names.insert(key, None);
    crate::bridge::dispatch_event(
        "equicord:reply-name-shown",
        json!({ "channelId": row.channel.to_string(), "messageId": row.message.to_string(), "name": shown }),
    );
    None
}

/// Another name in what the line is built from, taken back when this is dropped.
struct Renamed {
    field: *mut [usize; 3],
    native: [usize; 3],
    _name: String,
}

impl Renamed {
    /// # Safety
    ///
    /// `reply` is what Phoenix builds a line from, on the main thread, and outlives the value.
    unsafe fn new(reply: usize) -> Option<Renamed> {
        let at = NAME.load(Ordering::Relaxed);
        if at == 0 || !NAMES_ENABLED.load(Ordering::Relaxed) || !crate::utils::sys::is_plausible_ptr(reply) {
            return None;
        }
        let field = (reply + at) as *mut [usize; 3];
        // SAFETY: the caller's promise, and the locator saw the builder copy a string from here.
        let native @ [capacity, pointer, len] = unsafe { field.read() };
        if capacity == NO_TEXT || pointer < 0x10000 || len == 0 || len > MOST_NAME {
            return None;
        }
        // SAFETY: as above.
        let shown = std::str::from_utf8(unsafe { std::slice::from_raw_parts(pointer as *const u8, len) }).ok()?;
        let name = name_of(row::rendering()?, shown)?;
        // SAFETY: the builder only reads the string, and it is put back before `name` goes.
        unsafe { field.write([name.capacity(), name.as_ptr() as usize, name.len()]) };
        Some(Renamed {
            field,
            native,
            _name: name,
        })
    }
}

impl Drop for Renamed {
    fn drop(&mut self) {
        // SAFETY: `new` read these words from the same place.
        unsafe { self.field.write(self.native) };
    }
}

#[allow(clippy::too_many_arguments)]
extern "C-unwind" fn preview(
    line: usize,
    reply: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
    g: usize,
    h: usize,
    i: usize,
) -> usize {
    // SAFETY: set before the entry is patched.
    let original: Preview = unsafe { std::mem::transmute(PREVIEW.load(Ordering::Acquire)) };
    // SAFETY: Phoenix's own argument, which it borrows for the call.
    let renamed = std::panic::catch_unwind(|| unsafe { Renamed::new(reply) }).unwrap_or_default();
    let line = original(line, reply, c, d, e, f, g, h, i);
    drop(renamed);
    if !ENABLED.load(Ordering::Relaxed) || line == 0 {
        return line;
    }
    let text = std::panic::catch_unwind(|| text_of(row::rendering()?)).ok().flatten();
    let (Some(text), Some(native)) = (text, better_activities::native()) else {
        return line;
    };
    // SAFETY: the locator saw the builder return the row it pushed its last element onto. It takes over the text.
    unsafe {
        let shown = native.styled(native.line(0.0), |style| {
            style.flex_shrink(0.0);
            style.px::<1>(style.layout.font_size, FONT_SIZE);
            style.px::<1>(style.layout.padding + 24, 4.0);
            style.put(style.layout.text_color, 1u32);
            style.put(style.layout.text_color + 4, MUTED);
        });
        native.push_element(line, native.push(shown, &Child::text(SharedString::owned(&text))))
    }
}

fn locate(image: &Image) -> Result<usize, String> {
    let found: Vec<usize> = functions_referencing(image, b"\x0dreply-edited-")
        .intersection(&functions_referencing(image, b"reply-trailing"))
        .copied()
        .collect();
    let [builder] = found[..] else {
        return Err(format!("reply preview not unique ({} matches)", found.len()));
    };
    returns_row(image, builder)?;
    Ok(builder)
}

// Phoenix pushes more onto what the builder returns, as the hook does.
fn returns_row(image: &Image, builder: usize) -> Result<(), String> {
    // The compiler made several copies of the push, which call the same functions.
    let push = better_activities::locate(image)?[0].push_element;
    let inner = image.callees(push, Callees::CALLS);
    let callers: BTreeSet<_> = image
        .callers(builder)
        .into_iter()
        .filter_map(|site| image.function_bounds(site))
        .collect();
    let pushes = callers.into_iter().any(|(start, end)| {
        flow::walk(image, start, end, |insn, state| match insn.op {
            Op::Call(target)
                if state.argument(0) == flow::Value::Returned(Some(builder))
                    && super::called(image, target)
                        .is_some_and(|callee| callee == push || image.callees(callee, Callees::CALLS) == inner) =>
            {
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        })
        .is_some()
    });
    pushes
        .then_some(())
        .ok_or_else(|| "nothing is pushed onto the reply preview".to_owned())
}

/// Where the reply keeps the name: the first of its optional strings the builder copies, which it copies others with too.
fn locate_name(image: &Image, builder: usize) -> Result<usize, String> {
    let (start, end) = image.function_bounds(builder).ok_or("reply preview has no bounds")?;
    let mut optional = BTreeSet::new();
    let mut copied: Vec<(usize, i64)> = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Compare {
                lhs: Operand::Mem(mem),
                rhs: Operand::Imm(-1),
            } => {
                if let flow::Value::Offset {
                    from: Holder::Argument(1),
                    offset,
                } = state.address(mem, 0)
                {
                    optional.insert(offset);
                }
            }
            Op::Call(target) => {
                if let flow::Value::Offset {
                    from: Holder::Argument(1),
                    offset,
                } = state.argument(1)
                    && matches!(state.argument(0), flow::Value::Stack(_))
                    && let Some(callee) = super::called(image, target)
                {
                    copied.push((callee, offset));
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    copied.retain(|(_, offset)| optional.contains(offset));
    let &(copy, name) = copied.first().ok_or("the reply preview copies no name")?;
    if !copied.iter().any(|&(callee, offset)| callee == copy && offset != name) {
        return Err(format!("the reply preview copies its strings apart ({copied:x?})"));
    }
    Ok(name as usize)
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let target = locate(image)?;
    let name = locate_name(image, target);
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("reply preview"))?;
    if better_activities::native().is_none() {
        return Err("element builders not found".to_owned());
    }
    // SAFETY: the builder returns its row in a register, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, preview as *const () as usize, &PREVIEW) }?;
    std::mem::forget(hook);
    natives::register("watchReplies", |args| {
        ENABLED.store(args[0] == true, Ordering::Relaxed);
        *TEXTS.lock().unwrap_or_else(|error| error.into_inner()) = None;
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    natives::register("setReplyText", |args| {
        let message = super::id(&args[0]).ok_or("setReplyText: argument 1 is not a Discord id")?;
        let text = args[1]
            .as_str()
            .filter(|text| text.len() <= MOST_TEXT)
            .ok_or("setReplyText: argument 2 is not a short text")?;
        TEXTS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_or_insert_default()
            .insert(message, Some(text.to_owned()));
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    let name = match name {
        Ok(name) => {
            NAME.store(name, Ordering::Relaxed);
            natives::register("watchReplyNames", |args| {
                NAMES_ENABLED.store(args[0] == true, Ordering::Relaxed);
                *NAMES.lock().unwrap_or_else(|error| error.into_inner()) = None;
                crate::plugin_api::message_decorations::request_redraw();
                Ok(Value::Null)
            });
            natives::register("setReplyName", set_reply_name);
            format!("name at {name:#x}")
        }
        Err(error) => format!("names left alone ({error})"),
    };
    Ok(format!("at {:#x}, {name}", target - image.base))
}

fn set_reply_name(args: &Value) -> Result<Value, String> {
    let message = super::id(&args[0]).ok_or("setReplyName: argument 1 is not a Discord id")?;
    let [shown, name] = [1, 2].map(|n| args[n].as_str().filter(|text| text.len() <= MOST_NAME));
    let (Some(shown), Some(name)) = (shown, name.filter(|name| !name.is_empty())) else {
        return Err("setReplyName: arguments 2 and 3 are not names".to_owned());
    };
    NAMES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get_or_insert_default()
        .insert((message, shown.to_owned()), Some(name.to_owned()));
    crate::plugin_api::message_decorations::request_redraw();
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_reply_preview() {
        for variable in ["EQUICORD_TEST_PE"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let target = locate(&image).expect(variable);
            arguments::forwards(&image, target, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("reply preview")));
            let mut pins = Pins::open(&image, "chat_previews");
            pins.pin("preview", Address(target - image.base));
            pins.pin("name_offset", Offset(locate_name(&image, target).expect(variable)));
        }
    }
}
