//! Whether a picked sticker waits in the message box, with Phoenix's own preview and remove button, or goes out at once.
//! Phoenix decides that by one argument of the function every pick goes through.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};
use serde_json::Value;

use crate::patches::locate::x86_code;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Survivors, choose};
use crate::utils::ops::Op;

const ARGUMENTS: usize = 7;
const WAITS: usize = 3;

static PICK: AtomicUsize = AtomicUsize::new(0);
static WAIT: AtomicBool = AtomicBool::new(false);

type Pick = extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize) -> usize;

extern "C-unwind" fn pick(a: usize, b: usize, c: usize, waits: usize, e: usize, f: usize, g: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: Pick = unsafe { std::mem::transmute(PICK.load(Ordering::Acquire)) };
    let waits = if WAIT.load(Ordering::Relaxed) { 1 } else { waits };
    original(a, b, c, waits, e, f, g)
}

/// Where a function goes on when its byte argument `WAITS` is 0.
fn without(image: &Image, start: usize, end: usize) -> Option<usize> {
    let argument = match arguments::abi(image).ok()? {
        arguments::Abi::Win64 => Register::R9,
        arguments::Abi::SysV => Register::RCX,
        arguments::Abi::Arm64 => return None,
    };
    let code = x86_code(image, start, end);
    let mut holders = vec![argument];
    for pair in code.windows(2) {
        let [ins, next] = [&pair[0], &pair[1]];
        let registers = ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Register;
        let held = registers && holders.contains(&ins.op1_register().full_register());
        match ins.mnemonic() {
            Mnemonic::Mov if held => holders.push(ins.op0_register().full_register()),
            Mnemonic::Test if held && ins.op0_register() == ins.op1_register() && next.mnemonic() == Mnemonic::Je => {
                return Some(next.near_branch_target() as usize);
            }
            _ => {}
        }
    }
    None
}

/// `pick(pane, &sticker, source, waits, .., cx)` hands the pane and a copy of the sticker to one of two functions. The
/// one of pane_pickers.rs sends it.
fn decides(image: &Image, function: usize, sends: impl Fn(usize) -> bool) -> Result<usize, String> {
    let (start, end) = image.function_bounds(function).ok_or("no bounds")?;
    let without = without(image, start, end).ok_or("it does not ask whether a sticker waits")?;
    let (mut waiting, mut sent) = (None, None);
    let mut asked = false;
    flow::walk::<()>(image, start, end, |insn, state| {
        asked |= matches!(insn.op, Op::Branch(target) if target == without);
        if let Op::Call(target) = insn.op
            && asked
            && state.argument(0) == flow::Value::Argument(0)
            && matches!(state.argument(1), flow::Value::Stack(_))
            && let Some(callee) = super::called(image, target)
        {
            let side = if insn.at < without { &mut waiting } else { &mut sent };
            side.get_or_insert(callee);
        }
        ControlFlow::Continue(())
    });
    match (waiting, sent) {
        (Some(waiting), Some(sent)) if sends(sent) && waiting != sent => Ok(function),
        _ => Err("it does not choose between two ways".to_owned()),
    }
}

fn locate(image: &Image) -> Result<usize, String> {
    let senders: Vec<usize> = image
        .functions_in_file(b"chat/pane_pickers.rs")
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let mut callers: Vec<usize> = senders
        .iter()
        .flat_map(|&sender| image.callers(sender))
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    choose(callers, Survivors::One, |caller| {
        decides(image, caller, |callee| senders.contains(&callee))
    })
    .named("sticker pick")
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let target = locate(image)?;
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("sticker pick"))?;
    // SAFETY: the detour forwards all the pick takes and only turns the byte that says whether it waits.
    let hook = unsafe { Hook::install(target, pick as *const () as usize, &PICK) }?;
    std::mem::forget(hook);
    natives::register("holdPickedStickers", |args| {
        WAIT.store(args[0] == true, Ordering::Relaxed);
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
    fn locates_the_sticker_pick() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let target = locate(&image).expect(variable);
            arguments::forwards(&image, target, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("sticker pick")));
            Pins::open(&image, "chat_stickers").pin("pick", Address(target - image.base));
        }
    }
}
