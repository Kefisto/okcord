//! How many quick reactions the bar over a message has. Phoenix lists the emoji you use most, fills them up with a few
//! defaults and takes three.
//!
//! Where the count sits was found by PhoeCord (GPL-3.0-or-later).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

use crate::plugins::natives;
use crate::utils::image::Image;
use crate::utils::ops::{self, Op, Operand, Reg};

const SHIPPED: u32 = 3;
const MOST: u32 = 42;

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// The address of the count, the last four bytes of the instruction that stores it.
fn locate(image: &Image) -> Result<usize, String> {
    const DEFAULTS_BEFORE: usize = 2;
    let slices = image.literal_slice_refs(b"thumbsup");
    let lists: BTreeSet<(usize, usize)> = slices
        .iter()
        .flat_map(|slice| (0..=DEFAULTS_BEFORE).map(move |before| slice - before * 16))
        .flat_map(|table| image.lea_refs(table))
        .filter_map(|site| image.function_bounds(site))
        .collect();
    // Some builds fill the list up in a function of its own.
    let mut functions = lists.clone();
    functions.extend(
        lists
            .iter()
            .flat_map(|&(start, _)| image.callers(start))
            .filter_map(|site| image.function_bounds(site)),
    );
    let mut found = Vec::new();
    for (start, end) in functions {
        let code = ops::code(image, start, end);
        let fills_up = code.iter().any(|insn| {
            matches!(insn.op, Op::Compare { lhs: Operand::Reg(_), rhs: Operand::Imm(value) } if value == i64::from(SHIPPED))
        });
        let takes: Vec<usize> = code
            .iter()
            .filter(|insn| {
                // One on the stack pointer is an argument for a call.
                matches!(insn.op, Op::Store { src: Operand::Imm(value), mem, size: 8, .. }
                    if value == i64::from(SHIPPED) && mem.base != Some(Reg::SP))
            })
            .map(|insn| insn.at + insn.len - size_of::<u32>())
            .collect();
        if let (true, [take]) = (fills_up, &takes[..])
            && image.read_uint(*take, 4) == Some(SHIPPED as usize)
        {
            found.push(*take);
        }
    }
    match found[..] {
        [take] => Ok(take),
        _ => Err(format!("quick reaction count not unique ({} matches)", found.len())),
    }
}

fn set(count: u32) {
    let at = COUNT.load(Ordering::Acquire);
    if at != 0 {
        // SAFETY: the locator matched this 32-bit immediate in Phoenix's code, and its new value is as wide.
        let _ = unsafe { crate::utils::sys::write_code(at, &count.to_le_bytes()) };
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let at = locate(image)?;
    COUNT.store(at, Ordering::Release);
    natives::register("setQuickReactionCount", |args| {
        let count = args[0].as_u64().map_or(SHIPPED, |count| (count as u32).min(MOST));
        // On the thread that runs the patched code, so it never reads half of the new count.
        crate::plugin_api::notifications::run_on_app(move |_| set(count));
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    Ok(format!("at {:#x}", at - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_quick_reaction_count() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let count = locate(&image).expect(variable);
            Pins::open(&image, "chat_quick_reactions").pin("count", Address(count - image.base));
        }
    }
}
