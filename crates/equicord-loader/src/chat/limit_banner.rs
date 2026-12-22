//! The Nitro offer Phoenix puts over the chat input once a message is past its length limit.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::Value;

use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Operand};

const ARGUMENTS: usize = 4;

static BANNER: AtomicUsize = AtomicUsize::new(0);
static HIDDEN: AtomicBool = AtomicBool::new(false);

type Banner = extern "C-unwind" fn(*mut usize, usize, usize, usize) -> usize;

extern "C-unwind" fn banner(out: *mut usize, pane: usize, window: usize, cx: usize) -> usize {
    if HIDDEN.load(Ordering::Relaxed) {
        // SAFETY: the locator saw the function store zero there for no banner.
        unsafe { out.write(0) };
        return out as usize;
    }
    // SAFETY: set before the entry is patched.
    let original: Banner = unsafe { std::mem::transmute(BANNER.load(Ordering::Acquire)) };
    original(out, pane, window, cx)
}

fn locate(image: &Image) -> Result<usize, String> {
    let offers: Vec<usize> = functions_referencing(image, b"composer-char-count-banner-offers")
        .into_iter()
        .collect();
    let [offer] = offers[..] else {
        return Err(format!("offer not unique ({} matches)", offers.len()));
    };
    let callers: BTreeSet<usize> = image
        .callers(offer)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    let [target] = callers.into_iter().collect::<Vec<_>>()[..] else {
        return Err("the offer is not built in one place".to_owned());
    };
    let (start, end) = image.function_bounds(target).ok_or("the banner has no bounds")?;
    let mut called = false;
    let none_first = flow::walk(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(target) => called |= super::called(image, target) == Some(offer),
            Op::Store {
                mem,
                src: Operand::Imm(0),
                size: 8,
                ..
            } if state.address(mem, 0) == flow::Value::Argument(0) => return ControlFlow::Break(!called),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    if none_first == Some(true) {
        Ok(target)
    } else {
        Err("the banner is not optional".to_owned())
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let target = locate(image)?;
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("limit banner"))?;
    // SAFETY: the function writes its answer to its first argument, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, banner as *const () as usize, &BANNER) }?;
    std::mem::forget(hook);
    natives::register("hideLimitBanner", |args| {
        HIDDEN.store(args[0] == true, Ordering::Relaxed);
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
    fn locates_the_limit_banner() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let target = locate(&image).expect(variable);
            arguments::forwards(&image, target, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("limit banner")));
            Pins::open(&image, "chat_limit_banner").pin("banner", Address(target - image.base));
        }
    }
}
