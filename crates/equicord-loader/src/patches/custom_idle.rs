// Phoenix goes idle ten minutes after the last input, or after ten seconds in an experiment. Three functions pick
// between the two before they arm or check the idle clock. A fourth has the same pick as the limit of the phone
// notification timeout, which it reads in seconds, and keeps it, like Vencord's CustomIdle.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::OnceLock;

use iced_x86::{Mnemonic, OpKind};
use serde_json::Value as Json;

use super::locate::x86_code;
use crate::plugins::natives;
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::ops::Op;

const IDLE_MS: u32 = 600_000;
const EXPERIMENT_MS: u32 = 10_000;
const MILLISECONDS: u64 = 1_000;
const PRESENCE: &[u8] = b"client/src/ops/presence.rs";

static SITES: OnceLock<[usize; 3]> = OnceLock::new();

// Where `mov reg, 600000` keeps its immediate.
fn immediate(image: &Image, at: usize) -> Option<usize> {
    let ins = *x86_code(image, at, at + 6).first()?;
    let site = at + ins.len() - 4;
    (ins.mnemonic() == Mnemonic::Mov
        && ins.op0_kind() == OpKind::Register
        && ins.op1_kind() == OpKind::Immediate32
        && image.read(site, 4) == Some(&IDLE_MS.to_le_bytes()[..]))
    .then_some(site)
}

struct Pick {
    site: usize,
    limits_seconds: bool,
}

fn picks(image: &Image, function: usize) -> Vec<Pick> {
    let Some((start, end)) = image.function_bounds(function) else {
        return Vec::new();
    };
    let (mut load, mut picks, mut seconds) = (None, Vec::new(), false);
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Immediate { value, .. } if value == u64::from(IDLE_MS) => load = Some(insn.at),
            Op::Select { yes, no, .. } => {
                let values = [state.operand(yes), state.operand(no)];
                let of = |ms: u32| values.contains(&Value::Constant(u64::from(ms)));
                if of(IDLE_MS) && of(EXPERIMENT_MS) {
                    picks.extend(load);
                }
            }
            Op::Multiply { by, .. } => seconds |= state.operand(by) == Value::Constant(MILLISECONDS),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    picks.dedup();
    picks
        .into_iter()
        .filter_map(|at| {
            Some(Pick {
                site: immediate(image, at)?,
                limits_seconds: seconds,
            })
        })
        .collect()
}

fn locate(image: &Image) -> Result<[usize; 3], String> {
    let mut functions: Vec<usize> = image
        .find_code(&IDLE_MS.to_le_bytes())
        .ok_or("the code of this image cannot be searched")?
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    functions.sort_unstable();
    functions.dedup();
    let presence: Vec<usize> = image
        .functions_in_file(PRESENCE)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let (mut idle, mut limits) = (Vec::new(), Vec::new());
    for function in functions {
        for pick in picks(image, function) {
            if pick.limits_seconds {
                limits.push((function, pick.site));
            } else {
                idle.push((function, pick.site));
            }
        }
    }
    let [(limit, _)] = limits[..] else {
        return Err(format!("{} phone notification limits, expected 1", limits.len()));
    };
    if !presence.contains(&limit) || !idle.iter().any(|(function, _)| presence.contains(function)) {
        return Err("the idle time is not picked in ops/presence.rs".to_owned());
    }
    let functions: BTreeSet<usize> = idle.iter().map(|&(function, _)| function).collect();
    match idle[..] {
        [(_, a), (_, b), (_, c)] if functions.len() == 3 => Ok([a, b, c]),
        _ => Err(format!(
            "{} idle times in {} functions, expected 3",
            idle.len(),
            functions.len()
        )),
    }
}

fn set_idle_timeout(args: &Json) -> Result<Json, String> {
    let ms = match &args[0] {
        Json::Null => IDLE_MS,
        ms => ms
            .as_f64()
            .filter(|ms| *ms >= 1000.0)
            .ok_or("setIdleTimeout expects at least 1000 milliseconds or null")?
            .min(f64::from(u32::MAX)) as u32,
    };
    let sites = SITES.get().ok_or("the idle time was not found")?;
    // SAFETY: each site is the four byte immediate of a `mov` the locator decoded.
    let written = sites
        .iter()
        .all(|&site| unsafe { crate::utils::sys::write_code(site, &ms.to_le_bytes()) });
    Ok(Json::Bool(written))
}

pub fn install(image: &Image) -> String {
    match locate(image) {
        Ok(sites) => {
            let _ = SITES.set(sites);
            natives::register("setIdleTimeout", set_idle_timeout);
            let [a, b, c] = sites.map(|site| site - image.base);
            format!("CustomIdle: idle time at {a:#x}, {b:#x} and {c:#x}")
        }
        Err(err) => format!("CustomIdle: {err}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_idle_time() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image);
            let at = |site: usize| Address(site - image.base);
            let mut pins = Pins::open(&image, "custom_idle");
            pins.pin("first", found.as_ref().ok().map(|sites| at(sites[0])));
            let Ok(sites) = found.inspect_err(|error| println!("{variable}: {error}")) else {
                continue;
            };
            pins.list("sites", sites.map(at));
        }
    }
}
