//! What a chat pane does without going through a message command: ending the reply or the edit in it, and opening the
//! report dialog of a message. The chat crate hands these out in tables of functions, so an ended reply is found as
//! the entry a started one calls with what it answers.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;

use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::{Callees, Image, Slots, Survivors, choose};
use crate::utils::ops::{Op, Operand, Reg, Target};

/// The pending reply of a pane, as the reply's own tag and as the tag of none.
const REPLY: u64 = 2;
const NONE: u64 = u64::MAX;
const REPLY_WORDS: usize = 8;
/// Tells a report about a message the pane still has to look up from one that brings it.
const BY_ID: i64 = 2;
const REPORT_WORDS: usize = 0x80;
const MOST_ENTRIES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Steps {
    pub set_reply: Option<usize>,
    pub close_editor: Option<usize>,
    /// The function, and where what it reports keeps the id of the message.
    pub report: Option<(usize, usize)>,
}

impl Steps {
    /// # Safety
    ///
    /// `pane` is a ChatPaneView leased to the caller, on the main thread, and `cx` its Context.
    pub(super) unsafe fn close_reply(&self, pane: *mut c_void, cx: &mut [u64; 5]) {
        let Some(set) = self.set_reply else { return };
        let mut none = [0u64; REPLY_WORDS];
        none[0] = NONE;
        // SAFETY: the caller's promise, and the locator saw the setter tell this tag apart.
        unsafe {
            let set: extern "C-unwind" fn(*mut c_void, *const u64, *mut u64) = std::mem::transmute(set);
            set(pane, none.as_ptr(), cx.as_mut_ptr());
        }
    }

    /// # Safety
    ///
    /// As for `close_reply`.
    pub(super) unsafe fn close_editor(&self, pane: *mut c_void, cx: &mut [u64; 5]) {
        let Some(close) = self.close_editor else { return };
        // SAFETY: the caller's promise, and the locator checked that it takes no more.
        unsafe {
            let close: extern "C-unwind" fn(*mut c_void, *mut u64) = std::mem::transmute(close);
            close(pane, cx.as_mut_ptr());
        }
    }

    /// # Safety
    ///
    /// As for `close_reply`.
    pub(super) unsafe fn report(&self, pane: *mut c_void, message: u64, cx: &mut [u64; 5]) {
        let Some((report, id)) = self.report else { return };
        let mut target = [0u64; REPORT_WORDS];
        target[0] = BY_ID as u64;
        target[id / 8] = message;
        // SAFETY: the caller's promise. Under this tag the report owns nothing, and the locator keeps the id inside.
        unsafe {
            let report: extern "C-unwind" fn(*mut c_void, *const u64, *mut u64) = std::mem::transmute(report);
            report(pane, target.as_ptr(), cx.as_mut_ptr());
        }
    }
}

/// The tables of functions that hold one from `file`, by their first entry.
fn tables(image: &Image, file: &[u8]) -> BTreeSet<usize> {
    let slots = image.functions_in_file(file).into_iter().flat_map(|(function, _)| {
        // An entry can be a jump to the function.
        let mut entries = image.callers(function);
        entries.push(function);
        entries
            .into_iter()
            .flat_map(|entry| image.pointer_refs(entry))
            .collect::<Vec<_>>()
    });
    slots
        .filter_map(|slot| {
            (0..MOST_ENTRIES)
                .map(|back| slot - 8 * back)
                .take_while(|&at| image.slot(at, Slots::InCode).is_some())
                .find(|&at| !image.lea_refs(at).is_empty())
        })
        .collect()
}

/// Where the table a started reply reads keeps the function that shows it, which gets the pane, the reply and the
/// pane's Context.
fn shows_reply(image: &Image, (start, end): (usize, usize)) -> Option<usize> {
    let mut table = None;
    flow::walk(image, start, end, |insn, state| {
        let Op::Call(target) = insn.op else {
            return ControlFlow::Continue(());
        };
        let entry = match target {
            // Windows checks the target of an indirect call, which it takes in rax.
            Target::Slot(_) => state.value(Reg(0)),
            Target::Register(register) => state.value(register),
            Target::Memory(mem) => state.load(mem, 0, 8),
            Target::Direct(_) => Value::Unknown,
        };
        if let Value::Loaded {
            from: Holder::Stack,
            offset,
            ..
        } = entry
            && let Value::Stack(reply) = state.argument(1)
            && state.pointee(Value::Stack(reply)) == Value::Constant(REPLY)
            && let Some(table) = table.filter(|table| (0..8 * MOST_ENTRIES as i64).contains(&(offset - table)))
        {
            return ControlFlow::Break((offset - table) as usize);
        }
        if let Value::Stack(at) = state.argument(0) {
            table = Some(at);
        }
        ControlFlow::Continue(())
    })
}

/// Whether `function`, or what it hands its arguments to, tells the tag of no reply apart.
fn takes_none(image: &Image, function: usize) -> bool {
    let mut candidates = image.callees(function, Callees::CALLS);
    candidates.push(function);
    candidates
        .into_iter()
        .filter_map(|callee| image.function_bounds(callee))
        .any(|(start, end)| {
            flow::walk(image, start, end, |insn, state| {
                if let Op::Compare {
                    lhs,
                    rhs: Operand::Imm(-1),
                } = insn.op
                    && matches!(
                        state.operand(lhs),
                        Value::Loaded {
                            from: Holder::Argument(1),
                            offset: 0,
                            size: 8
                        }
                    )
                {
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            })
            .is_some()
        })
}

fn locate_set_reply(image: &Image) -> Result<usize, String> {
    let entry = choose(
        image.functions_in_file(b"chat/pane_edit.rs"),
        Survivors::One,
        |function| shows_reply(image, function).ok_or_else(|| "shows no reply".to_owned()),
    )
    .named("reply starter of the pane")?;
    choose(tables(image, b"chat/history_pane.rs"), Survivors::One, |table| {
        image
            .slot(table + entry, Slots::InCode)
            .filter(|&function| takes_none(image, function) && arguments::forwards(image, function, 3).is_ok())
            .ok_or_else(|| "takes no missing reply".to_owned())
    })
    .named("reply setter of the pane")
}

/// Whether `function` uses its argument `n` anywhere.
fn uses(image: &Image, function: usize, n: usize) -> bool {
    let (Some((start, end)), Ok(abi)) = (image.function_bounds(function), arguments::abi(image)) else {
        return false;
    };
    let register = flow::argument_registers(abi)[n];
    flow::walk(image, start, end, |insn, state| {
        if insn.reads & register.bit() != 0 && state.value(register) == Value::Argument(n as u8) {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })
    .is_some()
}

/// The only step on an edit that takes nothing but the pane and its Context.
pub(super) fn locate_close_editor(image: &Image) -> Result<usize, String> {
    let handed_out: BTreeSet<usize> = tables(image, b"chat/pane_edit.rs")
        .into_iter()
        .flat_map(|table| (0..MOST_ENTRIES).map_while(move |entry| image.slot(table + 8 * entry, Slots::InCode)))
        .collect();
    choose(
        image.functions_in_file(b"chat/pane_edit.rs"),
        Survivors::One,
        |(function, _)| {
            let out = |entry: usize| handed_out.contains(&entry);
            if !out(function) && !image.callers(function).into_iter().any(out) {
                return Err("not handed out".to_owned());
            }
            (uses(image, function, 1) && !uses(image, function, 2) && arguments::forwards(image, function, 2).is_ok())
                .then_some(function)
                .ok_or_else(|| "takes more".to_owned())
        },
    )
    .named("editor close of the pane")
}

/// `report(pane, &target, cx)` and where the target keeps the id, which it looks the message up by.
fn locate_report(image: &Image) -> Result<(usize, usize), String> {
    choose(
        image.functions_in_file(b"chat/pane_report.rs"),
        Survivors::One,
        |(start, end)| {
            let mut by_id = false;
            let id = flow::walk(image, start, end, |insn, state| {
                match insn.op {
                    Op::Compare {
                        lhs: Operand::Mem(mem),
                        rhs: Operand::Imm(BY_ID),
                    } => by_id |= state.address(mem, 0) == Value::Argument(1),
                    Op::Call(_)
                        if by_id
                            && let Some(offset) = (1..4).find_map(|n| match state.argument(n) {
                                Value::Loaded {
                                    from: Holder::Argument(1),
                                    offset,
                                    size: 8,
                                } => Some(offset as usize),
                                _ => None,
                            }) =>
                    {
                        return ControlFlow::Break(offset);
                    }
                    _ => {}
                }
                ControlFlow::Continue(())
            })
            .filter(|&id| id >= 8 && id % 8 == 0 && id < 8 * REPORT_WORDS)
            .ok_or_else(|| "looks no message up".to_owned())?;
            arguments::forwards(image, start, 3).map_err(|refusal| refusal.describe("report"))?;
            Ok((start, id))
        },
    )
    .named("message report of the pane")
}

/// What was found, and why the rest was not.
pub(super) fn locate(image: &Image) -> (Steps, Vec<String>) {
    let (set_reply, close_editor, report) = (
        locate_set_reply(image),
        locate_close_editor(image),
        locate_report(image),
    );
    let refused = [
        set_reply.as_ref().err(),
        close_editor.as_ref().err(),
        report.as_ref().err(),
    ];
    let refused = refused.into_iter().flatten().cloned().collect();
    let steps = Steps {
        set_reply: set_reply.ok(),
        close_editor: close_editor.ok(),
        report: report.ok(),
    };
    (steps, refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_what_ends_a_reply_and_an_edit_and_what_reports() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (steps, refused) = locate(&image);
            // The Linux build has no tables to read the reply and the editor from.
            if variable == "EQUICORD_TEST_PE" {
                assert_eq!(refused, [""; 0]);
            }
            let at = |function: usize| Address(function - image.base);
            let mut pins = Pins::open(&image, "chat_pane_steps");
            pins.pin("set_reply", steps.set_reply.map(at));
            pins.pin("close_editor", steps.close_editor.map(at));
            pins.pin("report", steps.report.map(|(report, _)| at(report)));
            pins.pin("report_id_offset", steps.report.map(|(_, id)| Offset(id)));
        }
    }
}
