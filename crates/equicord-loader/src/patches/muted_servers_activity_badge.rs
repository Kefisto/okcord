// Phoenix sums up what goes on in a server (voice, streams, a stage, activities) for the badge on its icon, and answers
// nothing for a muted one. The summary is the caller of the server mute check that tells a stage channel apart, and the
// server tooltip, which says "Muted", leads to that check.
// PhoeCord (GPL-3.0-or-later) found the check, see its locate/muted_media.rs.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::Mnemonic;

use super::locate::{functions_referencing, x86_body, x86_entry, x86_has_immediate};
use crate::api::settings_model;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image, Slots, Survivors, choose};
use crate::utils::ops::{Op, Target};

const CHECK_MOST_BYTES: usize = 0x80;
const GUILD_SETTINGS: u64 = 1;
const STAGE_CHANNEL: u64 = 13;

static MUTED: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Found {
    muted: usize,
    site: usize,
}

fn target(image: &Image, op: Op) -> Option<usize> {
    match op {
        Op::Call(Target::Direct(at)) => Some(at),
        Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
        _ => None,
    }
}

fn locate(image: &Image) -> Result<Found, String> {
    let tooltips = functions_referencing(image, b"GUILD_JOIN_REQUEST_STATUS_TOOLTIP_STARTED");
    let checks: BTreeSet<usize> = tooltips
        .into_iter()
        .flat_map(|tooltip| image.callees(tooltip, Callees::CALLS))
        .collect();
    let muted = choose(checks, Survivors::One, |check| {
        let (start, end) = image.function_bounds(check).ok_or("no bounds")?;
        if end - start > CHECK_MOST_BYTES {
            return Err("too large".to_owned());
        }
        // The settings are looked up in the client's map by their kind and the server's id.
        flow::walk(image, start, end, |insn, state| {
            let settings = matches!(insn.op, Op::Call(_))
                && state.argument(1) == Value::Constant(GUILD_SETTINGS)
                && state.argument(2) == Value::Argument(1)
                && matches!(
                    state.argument(0),
                    Value::Offset {
                        from: Holder::Argument(0),
                        ..
                    }
                );
            if settings {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .ok_or_else(|| format!("{:#x} looks no server settings up", check - image.base))?;
        x86_entry(image, check, 2)
    })
    .named("server mute check")?;
    let callers: BTreeSet<usize> = image
        .callers(muted)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    let site = choose(callers, Survivors::One, |caller| {
        let ((start, end), code) = x86_body(image, caller).ok_or("no bounds")?;
        if !code
            .iter()
            .any(|ins| ins.mnemonic() == Mnemonic::Cmp && x86_has_immediate(ins, STAGE_CHANNEL))
        {
            return Err(format!("{:#x} knows no stage channel", caller - image.base));
        }
        let mut sites = Vec::new();
        flow::walk::<()>(image, start, end, |insn, _| {
            sites.extend((target(image, insn.op) == Some(muted)).then_some(insn.at));
            ControlFlow::Continue(())
        });
        let [site] = sites[..] else {
            return Err(format!("{:#x} asks {} times", caller - image.base, sites.len()));
        };
        Ok(site)
    })
    .named("server activity summary")?;
    Ok(Found { muted, site })
}

extern "C-unwind" fn summary_asks(client: *const c_void, guild: u64) -> bool {
    if settings_model::get_or("plugins.MutedServersActivityBadge.enabled", false) {
        return false;
    }
    // SAFETY: set before the call is replaced, and the check takes these two arguments.
    let muted: extern "C-unwind" fn(*const c_void, u64) -> bool =
        unsafe { std::mem::transmute(MUTED.load(Ordering::Acquire)) };
    muted(client, guild)
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("MutedServersActivityBadge: {err}"),
    };
    let replaced = replace_direct_call(
        image,
        found.site,
        found.muted,
        summary_asks as *const () as usize,
        || {
            MUTED.store(found.muted, Ordering::Release);
            Ok(())
        },
    );
    match replaced {
        Ok(()) => format!(
            "MutedServersActivityBadge: replaced the mute check at {:#x}",
            found.site - image.base
        ),
        Err(err) => format!("MutedServersActivityBadge: {err}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_mute_check_of_the_activity_summary() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "muted_servers_activity_badge");
            pins.pin("muted", Address(found.muted - image.base));
            pins.pin("site", Address(found.site - image.base));
        }
    }
}
