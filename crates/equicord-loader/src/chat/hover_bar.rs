//! The buttons over a message as they are while Shift is held. Phoenix keeps whether it is in the state its rows are
//! drawn from, and hands that to every row in one snapshot.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};
use serde_json::Value;

use crate::patches::locate::x86_code;
use crate::plugin_api::message_decorations::request_redraw;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::x86_reg;

const ARGUMENTS: usize = 5;
/// The counts of an `Rc` and the borrow flag of the `RefCell` in it.
const SHARED: usize = 24;

static SNAPSHOT: AtomicUsize = AtomicUsize::new(0);
static SHIFT: AtomicUsize = AtomicUsize::new(0);
static EXPANDED: AtomicBool = AtomicBool::new(false);

type Snapshot = extern "C-unwind" fn(usize, *mut u8, usize, usize, usize) -> usize;

extern "C-unwind" fn snapshot(out: usize, state: *mut u8, c: usize, d: usize, e: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: Snapshot = unsafe { std::mem::transmute(SNAPSHOT.load(Ordering::Acquire)) };
    if !EXPANDED.load(Ordering::Relaxed) {
        return original(out, state, c, d, e);
    }
    // SAFETY: the locator saw the function read a bool there. Only the main thread touches the state, and it has its
    // own value back before anything else runs.
    unsafe {
        let shift = state.add(SHIFT.load(Ordering::Relaxed));
        let held = shift.replace(1);
        let out = original(out, state, c, d, e);
        shift.write(held);
        out
    }
}

/// Where the rows' state keeps whether Shift is held. The function that runs a message command reads it there when the
/// window does not know.
fn shift_field(image: &Image, runner: usize) -> Result<usize, String> {
    const LONGEST: usize = 0x100;
    let mut fields = BTreeSet::new();
    let callers: BTreeSet<_> = image
        .callers(runner)
        .into_iter()
        .filter_map(|site| image.function_bounds(site))
        .filter(|(start, end)| end - start <= LONGEST)
        .collect();
    for (start, end) in callers {
        let code = x86_code(image, start, end);
        let window = code
            .iter()
            .any(|ins| ins.mnemonic() == Mnemonic::Test && ins.op0_kind() == OpKind::Memory && ins.immediate8() == 1);
        let bytes: Vec<usize> = code
            .iter()
            .filter(|ins| ins.op1_kind() == OpKind::Memory && ins.memory_size().size() == 1)
            .filter(|ins| matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Movzx))
            .map(|ins| ins.memory_displacement64() as usize)
            .collect();
        if let (true, [field]) = (window, &bytes[..]) {
            fields.insert(*field);
        }
    }
    match fields.into_iter().collect::<Vec<_>>()[..] {
        [field] if field > SHARED => Ok(field - SHARED),
        ref fields => Err(format!("shift state not unique ({} matches)", fields.len())),
    }
}

fn locate(image: &Image) -> Result<(usize, usize), String> {
    const FEWEST_FIELDS: usize = 16;
    let shift = shift_field(image, super::pane::runner(image)?)?;
    let functions: BTreeSet<usize> = image
        .find_code(&(shift as u32).to_le_bytes())
        .ok_or("the code can't be searched")?
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    let mut found = Vec::new();
    for function in functions {
        let Some((start, end)) = image.function_bounds(function) else {
            continue;
        };
        let reads: Vec<(usize, Register)> = x86_code(image, start, end)
            .iter()
            .filter(|ins| ins.mnemonic() == Mnemonic::Movzx && ins.op1_kind() == OpKind::Memory)
            .filter(|ins| ins.memory_size().size() == 1 && ins.memory_displacement64() as usize == shift)
            .map(|ins| (ins.ip() as usize, ins.memory_base()))
            .collect();
        let [(site, base)] = reads[..] else { continue };
        let Some(base) = x86_reg(base) else { continue };
        let mut off_state = false;
        let mut written = BTreeSet::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            if insn.at == site {
                off_state = state.value(base) == flow::Value::Argument(1);
            }
            if let crate::utils::ops::Op::Store { mem, .. } = insn.op
                && let flow::Value::Offset {
                    from: flow::Holder::Argument(0),
                    offset,
                } = state.address(mem, 0)
            {
                written.insert(offset);
            }
            ControlFlow::Continue(())
        });
        if off_state && written.len() >= FEWEST_FIELDS {
            found.push(start);
        }
    }
    match found[..] {
        [snapshot] => Ok((snapshot, shift)),
        _ => Err(format!("row snapshot not unique ({} matches)", found.len())),
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let (target, shift) = locate(image)?;
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("row snapshot"))?;
    SHIFT.store(shift, Ordering::Relaxed);
    // SAFETY: the snapshot goes to the first argument, and the detour forwards all the function takes.
    let hook = unsafe { Hook::install(target, snapshot as *const () as usize, &SNAPSHOT) }?;
    std::mem::forget(hook);
    natives::register("expandMessageButtons", |args| {
        EXPANDED.store(args[0] == true, Ordering::Relaxed);
        request_redraw();
        Ok(Value::Null)
    });
    Ok(format!("at {:#x}, shift at {shift:#x}", target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_row_snapshot() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (target, shift) = locate(&image).expect(variable);
            arguments::forwards(&image, target, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("row snapshot")));
            let mut pins = Pins::open(&image, "chat_hover_bar");
            pins.pin("snapshot", Address(target - image.base));
            pins.pin("shift_offset", Offset(shift));
        }
    }
}
