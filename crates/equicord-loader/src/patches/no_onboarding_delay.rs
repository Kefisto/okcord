// The server onboarding page waits three seconds twice, each time in an async block that awaits a timer and then updates
// the page. The timer is ready at once for a zero duration.
// PhoeCord (GPL-3.0-or-later) found the waits, see its locate/onboarding.rs.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::x86_entry;
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{Op, Target};

const FILE: &[u8] = b"discord-desktop-onboarding-view/src/onboarding_flow.rs";
const DELAY_SECONDS: u64 = 3;
const TIMER_ARGUMENTS: usize = 5;

static TIMER: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, PartialEq)]
struct Found {
    timer: usize,
    waits: [usize; 2],
}

fn locate(image: &Image) -> Result<Found, String> {
    let mut waits = Vec::new();
    for (start, end) in image.functions_in_file(FILE) {
        flow::walk::<()>(image, start, end, |insn, state| {
            if let Op::Call(target) = insn.op
                && state.argument(2) == Value::Constant(DELAY_SECONDS)
                && state.argument(3) == Value::Constant(0)
            {
                let timer = match target {
                    Target::Direct(at) => Some(at),
                    Target::Slot(slot) => image.slot(slot, Slots::InCode),
                    _ => None,
                };
                waits.extend(timer.map(|timer| (insn.at, timer)));
            }
            ControlFlow::Continue(())
        });
    }
    waits.sort_unstable();
    waits.dedup();
    let [(first, timer), (second, other)] = waits[..] else {
        return Err(format!(
            "{} three second waits on the onboarding page, expected 2",
            waits.len()
        ));
    };
    if timer != other {
        return Err("the onboarding page waits on two different timers".to_owned());
    }
    Ok(Found {
        timer: x86_entry(image, timer, TIMER_ARGUMENTS)?,
        waits: [first, second],
    })
}

extern "C-unwind" fn wait(out: usize, executor: usize, seconds: u64, nanoseconds: u64, caller: usize) -> usize {
    let seconds = if settings_model::get_or("plugins.NoOnboardingDelay.enabled", false) {
        0
    } else {
        seconds
    };
    // SAFETY: set before the calls are replaced, and the timer takes these five arguments.
    let timer: extern "C-unwind" fn(usize, usize, u64, u64, usize) -> usize =
        unsafe { std::mem::transmute(TIMER.load(Ordering::Acquire)) };
    timer(out, executor, seconds, nanoseconds, caller)
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("NoOnboardingDelay: {err}"),
    };
    for site in found.waits {
        let replaced = replace_direct_call(image, site, found.timer, wait as *const () as usize, || {
            TIMER.store(found.timer, Ordering::Release);
            Ok(())
        });
        if let Err(err) = replaced {
            return format!("NoOnboardingDelay: wait at {:#x}: {err}", site - image.base);
        }
    }
    let [first, second] = found.waits.map(|site| site - image.base);
    format!("NoOnboardingDelay: replaced the waits at {first:#x} and {second:#x}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_onboarding_waits() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "no_onboarding_delay");
            pins.pin("timer", Address(found.timer - image.base));
            pins.list("waits", found.waits.map(|site| Address(site - image.base)));
        }
    }
}
