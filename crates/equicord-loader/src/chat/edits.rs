//! Which message is being edited. The chat pane keeps the editor in one of its fields. The function that fills it tells
//! the message, and the field itself, read whenever the pane is drawn, that the edit is still open.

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
/// Where a pane keeps its editor.
static EDITOR: AtomicUsize = AtomicUsize::new(0);
static EDITS: Mutex<Vec<Edit>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edit {
    /// Where the pane is. It only tells the panes apart that are open.
    pane: usize,
    /// The pane's entity, which no later pane has.
    entity: u64,
    /// The editor's entity. Every edit has another one.
    editor: u64,
    message: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Targets {
    start: usize,
    editor: usize,
}

type Start = extern "C-unwind" fn(usize, usize, usize, usize) -> usize;

fn edits<R>(change: impl FnOnce(&mut Vec<Edit>) -> R) -> R {
    change(&mut EDITS.lock().unwrap_or_else(|error| error.into_inner()))
}

/// The entity of the editor that is open in a pane.
///
/// # Safety
///
/// `pane` is a ChatPaneView on the main thread, and `EDITOR` is set.
unsafe fn open_editor(pane: usize) -> Option<u64> {
    // SAFETY: the caller's promise. The pane keeps a tag here, and the editor's handle behind it where that is 1.
    let [tag, editor] = unsafe { ((pane + EDITOR.load(Ordering::Acquire)) as *const [u64; 2]).read() };
    (tag == 1).then_some(editor)
}

/// Forgets an edit whose editor is gone, however it ended.
///
/// # Safety
///
/// `pane` is a ChatPaneView on the main thread.
pub(crate) unsafe fn drawn(pane: usize) {
    if EDITOR.load(Ordering::Acquire) == 0 || edits(|edits| edits.is_empty()) {
        return;
    }
    // SAFETY: the caller's promise.
    let open = unsafe { open_editor(pane) };
    edits(|edits| edits.retain(|edit| edit.pane != pane || Some(edit.editor) == open));
}

extern "C-unwind" fn start(pane: usize, message: usize, text: usize, cx: usize) -> usize {
    // SAFETY: Phoenix calls this with a pane and its Context, a Context is the App and then the view's WeakEntity.
    let (before, entity) = unsafe { (open_editor(pane), (cx as *const u64).add(1).read()) };
    // SAFETY: set before the entry is patched.
    let original: Start = unsafe { std::mem::transmute(START.load(Ordering::Acquire)) };
    let result = original(pane, message, text, cx);
    // SAFETY: as above. A message that is gone or can't be edited leaves the editor that was open.
    if let Some(editor) = unsafe { open_editor(pane) }.filter(|&editor| Some(editor) != before) {
        edits(|edits| {
            edits.retain(|edit| edit.pane != pane);
            if edits.len() >= MOST_EDITS {
                edits.remove(0);
            }
            edits.push(Edit {
                pane,
                entity,
                editor,
                message: message as u64,
            });
        });
    }
    result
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
    let start = choose(image.functions_in_file(PANE_FILE), Survivors::One, |function| {
        if !stores(image, function, 1).contains(&editor) {
            return Err("opens no editor".to_owned());
        }
        arguments::forwards(image, function.0, ARGUMENTS).map_err(|refusal| refusal.describe("edit start"))?;
        Ok(function.0)
    })
    .named("edit start")?;
    let editor = usize::try_from(editor).map_err(|_| "the editor is in front of the pane")?;
    Ok(Targets { start, editor })
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let targets = locate(image)?;
    EDITOR.store(targets.editor, Ordering::Release);
    // SAFETY: the locator checked that the start takes no more than the four words the detour forwards, and the detour
    // hands its result back.
    let hook = unsafe { Hook::install(targets.start, start as *const () as usize, &START) }?;
    std::mem::forget(hook);
    natives::register("editingMessage", |args| {
        let channel = super::id(&args[0]).ok_or("editingMessage: argument 1 is not a Discord id")?;
        let entity = pane::entity_of(channel);
        let edit = edits(|edits| edits.iter().find(|edit| Some(edit.entity) == entity).copied());
        Ok(edit
            .filter(|edit| row::seen(edit.message).is_some_and(|row| row.channel == channel))
            .map_or(Value::Null, |edit| json!(edit.message.to_string())))
    });
    Ok(format!(
        "at {:#x}, editor at {:#x}",
        targets.start - image.base,
        targets.editor
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_what_starts_an_edit() {
        let Some((_memory, image)) = load("EQUICORD_TEST_PE") else {
            return;
        };
        let targets = locate(&image).unwrap();
        let mut pins = Pins::open(&image, "chat_edits");
        pins.pin("start", Address(targets.start - image.base));
        pins.pin("editor_offset", Offset(targets.editor));
    }

    extern "C-unwind" fn opens(pane: usize, message: usize, _text: usize, _cx: usize) -> usize {
        if message != 0 {
            // SAFETY: the test's pane has these two words behind its first.
            unsafe { ((pane + 8) as *mut [u64; 2]).write([1, message as u64 + 100]) };
        }
        3
    }

    #[test]
    fn an_edit_is_the_one_whose_editor_is_open() {
        // The pane's editor is behind its first word here, and 0 would mean that it was not found.
        let mut pane = [9u64, 0, 0];
        let at = &raw mut pane as usize;
        EDITOR.store(8, Ordering::Release);
        START.store(opens as *const () as usize, Ordering::Release);
        let cx = [0u64, 7];
        let cx = &raw const cx as usize;
        let open = || edits(|edits| edits.iter().map(|edit| (edit.entity, edit.message)).collect::<Vec<_>>());
        edits(Vec::clear);

        assert_eq!(start(at, 5, 0, cx), 3);
        assert_eq!(open(), [(7, 5)]);
        start(at, 0, 0, cx);
        assert_eq!(
            open(),
            [(7, 5)],
            "an edit that did not start leaves the one that is open"
        );
        start(at, 6, 0, cx);
        assert_eq!(open(), [(7, 6)]);
        // SAFETY: `at` is the test's pane.
        unsafe {
            drawn(at);
            assert_eq!(open(), [(7, 6)]);
            ((at + 8) as *mut u64).write(0);
            drawn(at);
        }
        assert_eq!(open(), []);
        EDITOR.store(0, Ordering::Release);
    }
}
