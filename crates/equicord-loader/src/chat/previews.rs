//! A text at the end of the line that quotes the message a reply answers. Phoenix builds the line onto the row it is
//! handed and hands that back, so one more element goes behind its own.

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
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

const ARGUMENTS: usize = 9;
const MOST_TEXTS: usize = 4096;
const MOST_TEXT: usize = 64;
const FONT_SIZE: f32 = 12.0;
const MUTED: [f32; 4] = [0.61, 0.05, 0.62, 1.0];

static PREVIEW: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
/// By the id of the reply. None for one that was asked about and has no text yet.
static TEXTS: Mutex<Option<HashMap<u64, Option<String>>>> = Mutex::new(None);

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
    let line = original(line, reply, c, d, e, f, g, h, i);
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

pub(super) fn install(image: &Image) -> Result<String, String> {
    let target = locate(image)?;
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
    Ok(format!("at {:#x}", target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_reply_preview() {
        for variable in ["EQUICORD_TEST_PE"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let target = locate(&image).expect(variable);
            arguments::forwards(&image, target, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("reply preview")));
            Pins::open(&image, "chat_previews").pin("preview", Address(target - image.base));
        }
    }
}
