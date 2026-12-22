// Before it jumps to a message, Phoenix asks one function whether to refuse: the author is blocked or ignored, or likely
// a spammer. It writes what to say, and an own variant for "go ahead", which the detour always answers.
// PhoeCord (GPL-3.0-or-later) found the check, see jump_rejection in its table/misc.rs.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::{ControlFlow, RangeInclusive};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::x86_entry;
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Survivors, choose};
use crate::utils::ops::Op;

const ALLOWED: u64 = 1 << 63;
const BLOCKED: u64 = ALLOWED + 1;
const IGNORED: u64 = ALLOWED + 2;
const CHECK_BYTES: RangeInclusive<usize> = 0x200..=0x800;

static CHECK_TRAMP: AtomicUsize = AtomicUsize::new(0);

// It first asks whether the client blocks the message's author, and its answers are the three variants without a name to
// show. Only functions with one of their tags as a constant are walked.
fn locate(image: &Image) -> Result<usize, String> {
    let sites = image
        .find_code(&BLOCKED.to_le_bytes())
        .ok_or("the code of this image cannot be searched")?;
    let candidates: BTreeSet<usize> = sites
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    choose(candidates, Survivors::One, |check| {
        let (start, end) = image.function_bounds(check).ok_or("no bounds")?;
        if !CHECK_BYTES.contains(&(end - start)) {
            return Err("not its size".to_owned());
        }
        let mut asked = None;
        let mut answers = BTreeSet::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            match insn.op {
                Op::Call(_) if asked.is_none() => {
                    asked = Some(state.argument(0) == Value::Argument(1) && state.argument(1) == Value::Argument(2));
                }
                Op::Store { src, mem, size: 8, .. } if state.address(mem, 0) == Value::Argument(0) => {
                    if let Value::Constant(answer) = state.operand(src) {
                        answers.insert(answer);
                    }
                }
                _ => {}
            }
            if asked == Some(false) {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        if asked != Some(true) || !answers.contains(&ALLOWED) || !answers.contains(&BLOCKED) {
            return Err(format!("{:#x} refuses no jump", check - image.base));
        }
        if answers.iter().any(|answer| !(ALLOWED..=IGNORED).contains(answer)) {
            return Err(format!("{:#x} has other answers", check - image.base));
        }
        x86_entry(image, check, 3)
    })
    .named("jump rejection check")
}

extern "C-unwind" fn check_detour(answer: *mut u64, client: *const c_void, message: *const c_void) -> *mut u64 {
    if settings_model::get_or("plugins.NoUnblockToJump.enabled", false) {
        // SAFETY: the caller's output slot, and the variant owns nothing.
        unsafe { answer.write(ALLOWED) };
        return answer;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut u64, *const c_void, *const c_void) -> *mut u64 =
        unsafe { std::mem::transmute(CHECK_TRAMP.load(Ordering::Acquire)) };
    original(answer, client, message)
}

pub fn install(image: &Image) -> String {
    let check = match locate(image) {
        Ok(check) => check,
        Err(err) => return format!("NoUnblockToJump: {err}"),
    };
    // SAFETY: the check takes the three arguments the detour passes on and returns its output pointer.
    match unsafe { Hook::install(check, check_detour as *const () as usize, &CHECK_TRAMP) } {
        Ok(hook) => {
            std::mem::forget(hook);
            format!("NoUnblockToJump: hooked the jump check at {:#x}", check - image.base)
        }
        Err(err) => format!("NoUnblockToJump: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_jump_check() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image);
            let _ = found.as_ref().inspect_err(|error| println!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "no_unblock_to_jump");
            pins.pin("check", found.ok().map(|at| Address(at - image.base)));
        }
    }
}
