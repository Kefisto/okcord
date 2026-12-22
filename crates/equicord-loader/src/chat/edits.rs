//! Which message is being edited. The chat pane keeps the editor in one of its fields, so the functions that fill and
//! empty that field tell when an edit starts and ends.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

use super::{pane, row};
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Survivors, choose};
use crate::utils::ops::{Op, Operand};

const PANE_FILE: &[u8] = b"chat/pane_edit.rs";
const ARGUMENTS: usize = 4;
const MOST_EDITS: usize = 16;

static START: AtomicUsize = AtomicUsize::new(0);
static SAVE: AtomicUsize = AtomicUsize::new(0);
static CLOSE: AtomicUsize = AtomicUsize::new(0);
static EDITS: Mutex<Vec<Edit>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edit {
    /// Where the pane is. It only tells the panes apart that are open.
    pane: usize,
    /// The pane's entity, which no later pane has.
    entity: u64,
    message: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Targets {
    start: usize,
    save: usize,
    close: usize,
}

type Step = extern "C-unwind" fn(usize, usize, usize, usize) -> usize;

fn edits<R>(change: impl FnOnce(&mut Vec<Edit>) -> R) -> R {
    change(&mut EDITS.lock().unwrap_or_else(|error| error.into_inner()))
}

fn ended(pane: usize) {
    edits(|edits| edits.retain(|edit| edit.pane != pane));
}

extern "C-unwind" fn start(pane: usize, message: usize, text: usize, cx: usize) -> usize {
    ended(pane);
    if row::seen(message as u64).is_some() && crate::utils::sys::is_plausible_ptr(cx) {
        // SAFETY: a Context is the App and then the view's WeakEntity, whose first word is its id.
        let entity = unsafe { (cx as *const u64).add(1).read() };
        edits(|edits| {
            if edits.len() >= MOST_EDITS {
                edits.remove(0);
            }
            edits.push(Edit {
                pane,
                entity,
                message: message as u64,
            });
        });
    }
    // SAFETY: set before the entry is patched.
    let original: Step = unsafe { std::mem::transmute(START.load(Ordering::Acquire)) };
    original(pane, message, text, cx)
}

extern "C-unwind" fn save(pane: usize, b: usize, c: usize, d: usize) -> usize {
    ended(pane);
    // SAFETY: set before the entry is patched.
    let original: Step = unsafe { std::mem::transmute(SAVE.load(Ordering::Acquire)) };
    original(pane, b, c, d)
}

extern "C-unwind" fn close(pane: usize, b: usize, c: usize, d: usize) -> usize {
    ended(pane);
    // SAFETY: set before the entry is patched.
    let original: Step = unsafe { std::mem::transmute(CLOSE.load(Ordering::Acquire)) };
    original(pane, b, c, d)
}

/// The fields of its first argument `function` stores `value` in, as eight bytes.
fn stores(image: &Image, (start, end): (usize, usize), value: u64) -> BTreeSet<i64> {
    let mut fields = BTreeSet::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Store { src, mem, size: 8, .. } = insn.op
            && state.operand(src) == flow::Value::Constant(value)
            && let flow::Value::Offset {
                from: Holder::Argument(0),
                offset,
            } = state.address(mem, 0)
        {
            fields.insert(offset);
        }
        ControlFlow::Continue(())
    });
    fields
}

/// The fields of its first argument `function` compares with nothing.
fn asks(image: &Image, (start, end): (usize, usize)) -> BTreeSet<i64> {
    let mut fields = BTreeSet::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Compare {
            lhs: Operand::Mem(mem),
            rhs: Operand::Imm(0),
        } = insn.op
            && let flow::Value::Offset {
                from: Holder::Argument(0),
                offset,
            } = state.address(mem, 0)
        {
            fields.insert(offset);
        }
        ControlFlow::Continue(())
    });
    fields
}

fn locate(image: &Image) -> Result<Targets, String> {
    let close = super::pane_steps::locate_close_editor(image)?;
    let bounds = image.function_bounds(close).ok_or("editor close has no bounds")?;
    let emptied: Vec<i64> = stores(image, bounds, 0)
        .intersection(&asks(image, bounds))
        .copied()
        .collect();
    let [editor] = emptied[..] else {
        return Err(format!("the pane's editor is not unique ({emptied:x?})"));
    };
    let that = |value: u64, name: &str| {
        choose(image.functions_in_file(PANE_FILE), Survivors::One, |function| {
            if function.0 == close || !stores(image, function, value).contains(&editor) {
                return Err("leaves the editor".to_owned());
            }
            arguments::forwards(image, function.0, ARGUMENTS).map_err(|refusal| refusal.describe(name))?;
            Ok(function.0)
        })
        .named(name)
    };
    Ok(Targets {
        start: that(1, "edit start")?,
        save: that(0, "edit save")?,
        close,
    })
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let targets = locate(image)?;
    arguments::forwards(image, targets.close, ARGUMENTS).map_err(|refusal| refusal.describe("editor close"))?;
    let steps = [
        (targets.close, close as Step, &CLOSE),
        (targets.save, save as Step, &SAVE),
        // The last one, so that no edit starts that would not end.
        (targets.start, start as Step, &START),
    ];
    for (target, detour, original) in steps {
        // SAFETY: the locator checked that the function takes no more than the four words the detour forwards, and the
        // detour hands its result back.
        let hook = unsafe { Hook::install(target, detour as usize, original) }?;
        std::mem::forget(hook);
    }
    natives::register("editingMessage", |args| {
        let channel = super::id(&args[0]).ok_or("editingMessage: argument 1 is not a Discord id")?;
        let entity = pane::entity_of(channel);
        let edit = edits(|edits| edits.iter().find(|edit| Some(edit.entity) == entity).copied());
        Ok(edit
            .filter(|edit| row::seen(edit.message).is_some_and(|row| row.channel == channel))
            .map_or(Value::Null, |edit| json!(edit.message.to_string())))
    });
    Ok(format!("at {:#x}", targets.start - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_what_starts_and_ends_an_edit() {
        let Some((_memory, image)) = load("EQUICORD_TEST_PE") else {
            return;
        };
        let targets = locate(&image).unwrap();
        arguments::forwards(&image, targets.close, ARGUMENTS)
            .unwrap_or_else(|refusal| panic!("{}", refusal.describe("editor close")));
        let mut pins = Pins::open(&image, "chat_edits");
        pins.pin("start", Address(targets.start - image.base));
        pins.pin("save", Address(targets.save - image.base));
    }

    #[test]
    fn an_edit_ends_with_its_pane() {
        edits(Vec::clear);
        for pane in [1, 2] {
            edits(|edits| {
                edits.push(Edit {
                    pane,
                    entity: 7,
                    message: 9,
                });
            });
        }
        ended(1);
        assert_eq!(
            edits(|edits| edits.iter().map(|edit| edit.pane).collect::<Vec<_>>()),
            [2]
        );
        edits(Vec::clear);
    }
}
