//! Whether a reaction picker opens with Super Reaction on. The toggle is a byte of the picker, which its constructor
//! leaves off.
//!
//! The toggle was found by PhoeCord (GPL-3.0-or-later).

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::Value;

use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::{Bounded, Callees, Image};
use crate::utils::ops::Op;

const ARGUMENTS: usize = 6;

static NEW: AtomicUsize = AtomicUsize::new(0);
static TOGGLE: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);

macro_rules! forward {
    ($($name:ident),*) => {
        type New = extern "C-unwind" fn(*mut u8, $(forward!(@word $name)),*) -> *mut u8;

        #[allow(clippy::too_many_arguments)]
        extern "C-unwind" fn new(out: *mut u8, $($name: usize),*) -> *mut u8 {
            // SAFETY: set before the entry is patched.
            let original: New = unsafe { std::mem::transmute(NEW.load(Ordering::Acquire)) };
            let picker = original(out, $($name),*);
            if ON.load(Ordering::Relaxed) && !out.is_null() {
                // SAFETY: the constructor just wrote a picker to `out`, whose toggle is this byte.
                unsafe { out.add(TOGGLE.load(Ordering::Relaxed)).write(1) };
            }
            picker
        }
    };
    (@word $name:ident) => { usize };
}
forward!(b, c, d, e, f);

/// The picker's toggle byte, which the model of the toggle copies out of the picker it borrows.
fn toggle(image: &Image, model: usize) -> Result<usize, String> {
    let (start, end) = image.function_bounds(model).ok_or("toggle model has no bounds")?;
    let mut read = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Load { mem, size: 1, .. } = insn.op
            && let flow::Value::Offset {
                from: Holder::Argument(1),
                offset,
            } = state.address(mem, 0)
        {
            read.push(offset as usize);
        }
        ControlFlow::Continue(())
    });
    // It reads the toggle on the way of a user with Nitro and on the other.
    let mut twice: Vec<usize> = read
        .iter()
        .copied()
        .filter(|at| read.iter().filter(|other| *other == at).count() == 2)
        .collect();
    twice.dedup();
    twice.sort_unstable();
    twice.dedup();
    match twice[..] {
        [one] => Ok(one),
        _ => Err(format!("super reaction toggle unclear ({read:x?})")),
    }
}

/// Whether `function` ends in a copy of a whole picker to where it returns one.
fn constructs(image: &Image, function: usize, toggle: usize) -> bool {
    const PADDING: usize = 0x10;
    let Some((start, end)) = image.function_bounds(function) else {
        return false;
    };
    flow::walk(image, start, end, |insn, state| {
        if let Op::Call(_) = insn.op
            && state.argument(0) == flow::Value::Argument(0)
            && matches!(state.argument(1), flow::Value::Stack(_))
            && let flow::Value::Constant(len) = state.argument(2)
            && (toggle + 1..=toggle + PADDING).contains(&(len as usize))
        {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })
    .is_some()
}

fn locate(image: &Image) -> Result<(usize, usize), String> {
    const MOST_CALLERS: u32 = 300;
    let models: Vec<usize> = functions_referencing(image, b"super_reaction_toggle_education")
        .into_iter()
        .collect();
    let [model] = models[..] else {
        return Err(format!("super reaction toggle not unique ({} matches)", models.len()));
    };
    let toggle = toggle(image, model)?;
    let related: BTreeSet<usize> = image
        .callees(model, Callees::CALLS)
        .into_iter()
        .filter(|&callee| matches!(image.callers_within(callee, MOST_CALLERS), Bounded::Within(_)))
        .flat_map(|callee| image.callers(callee))
        .filter_map(|site| image.function_start(site))
        .filter(|&function| function != model)
        .collect();
    let found: Vec<usize> = related
        .into_iter()
        .filter(|&function| constructs(image, function, toggle))
        .collect();
    match found[..] {
        [new] => Ok((new, toggle)),
        _ => Err(format!(
            "reaction picker constructor not unique ({} matches)",
            found.len()
        )),
    }
}

// Windows passes one argument less than Linux. The word the detour passes on in its place is only the caller's stack.
fn takes(image: &Image, new: usize) -> Result<(), String> {
    match arguments::forwards(image, new, ARGUMENTS) {
        Ok(()) | Err(arguments::Refusal::Fewer { .. }) => Ok(()),
        Err(refusal) => Err(refusal.describe("reaction picker constructor")),
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let (target, toggle) = locate(image)?;
    takes(image, target)?;
    TOGGLE.store(toggle, Ordering::Relaxed);
    // SAFETY: the constructor writes the picker to its hidden first argument, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, new as *const () as usize, &NEW) }?;
    std::mem::forget(hook);
    natives::register("setSuperReactByDefault", |args| {
        ON.store(args[0] == true, Ordering::Relaxed);
        Ok(Value::Null)
    });
    Ok(format!("at {:#x}, toggle at {toggle:#x}", target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_reaction_picker_constructor() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (new, toggle) = locate(&image).expect(variable);
            takes(&image, new).expect(variable);
            let mut pins = Pins::open(&image, "chat_super_reactions");
            pins.pin("new", Address(new - image.base));
            pins.pin("toggle_offset", Offset(toggle));
        }
    }
}
