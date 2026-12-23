//! Holds the first click on a voice or stage channel row, for VoiceChatDoubleClick.
//!
//! Phoenix shows a call before it asks the gateway for it, so the click has to be held before it does anything. The
//! click listener of a channel row opens the channel through a function of its own, which keeps how the row was
//! clicked in the workspace while it runs the navigation all other ways to a channel share. Nothing but a row calls
//! it, so a join from a menu, an invite or a plugin never gets here.

use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value as Json;

use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Operand, Target};

const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const GUILD_VOICE: i64 = 2;
const GUILD_STAGE_VOICE: i64 = 13;
const CORE: &[u8] = b"discord-desktop-workspace/src/nav/nav_core.rs";
const NAV: &[u8] = b"discord-desktop-workspace/src/nav.rs";
const VOICE_OPS: &[u8] = b"client/src/ops/voice.rs";

type OpenRow = extern "C-unwind" fn(*mut c_void, u64, usize, *mut c_void, *mut c_void);
type IsVocal = extern "C-unwind" fn(*mut c_void, u64, *mut c_void) -> bool;
type Get = extern "C-unwind" fn(*mut c_void) -> *mut c_void;
type InCall = extern "C-unwind" fn(*mut c_void, u64) -> bool;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FOUND: OnceLock<Found> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static HELD: Mutex<Option<(u64, Instant)>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Found {
    /// Opens the channel of a clicked row: workspace, channel, how it opens, focus, app.
    open_row: usize,
    /// Whether a channel is a voice or stage channel: workspace, channel, app.
    is_vocal: usize,
    /// The account of an app.
    account: usize,
    /// The client of an account.
    client: usize,
    /// Whether a client is in the call of a channel.
    in_call: usize,
}

fn direct(op: Op) -> Option<usize> {
    match op {
        Op::Call(Target::Direct(callee)) => Some(callee),
        _ => None,
    }
}

/// The navigation `function` runs, when it keeps its third argument in the workspace for that long.
fn runs_for_a_row(image: &Image, function: usize) -> Option<usize> {
    const NOT_A_ROW: u64 = 2;
    let (start, end) = image.function_bounds(function)?;
    let (mut kept, mut navigation) = (None, None);
    flow::walk(image, start, end, |insn, state| {
        if let Op::Store { src, mem, size: 1, .. } = insn.op
            && let Value::Offset {
                from: Holder::Argument(0),
                offset,
            } = state.address(mem, 0)
        {
            match state.operand(src) {
                Value::Argument(2) => kept = Some(offset),
                Value::Constant(NOT_A_ROW) if kept == Some(offset) && navigation.is_some() => {
                    return ControlFlow::Break(());
                }
                _ => {}
            }
        } else if let Some(callee) = direct(insn.op)
            && kept.is_some()
            && state.argument(0) == Value::Argument(0)
            && state.argument(1) == Value::Argument(1)
        {
            navigation = Some(callee);
        }
        ControlFlow::Continue(())
    })?;
    navigation
}

fn open_row(image: &Image) -> Result<(usize, usize), String> {
    let core: Vec<usize> = image.functions_in_file(CORE).iter().map(|&(start, _)| start).collect();
    let mut callers: Vec<usize> = core
        .iter()
        .flat_map(|&function| image.callers(function))
        .filter_map(|site| image.function_start(site))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    let found: Vec<(usize, usize)> = callers
        .into_iter()
        .filter_map(|caller| Some((caller, runs_for_a_row(image, caller)?)))
        .filter(|(_, navigation)| core.contains(navigation))
        .collect();
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("row click not unique ({} matches)", found.len())),
    }
}

/// How `function` gets from the app to the client, when all it compares is a channel's type with the two vocal ones.
fn vocal(image: &Image, function: (usize, usize)) -> Option<(usize, usize)> {
    let (mut types, mut account, mut client) = (Vec::new(), None, None);
    flow::walk::<()>(image, function.0, function.1, |insn, state| {
        match insn.op {
            Op::Compare {
                rhs: Operand::Imm(value),
                ..
            } => types.push(value),
            Op::Call(_) if let Some(callee) = direct(insn.op) => {
                if account.is_none() && state.argument(0) == Value::Argument(2) {
                    account = Some(callee);
                } else if account.is_some() && client.is_none() && state.argument(0) == Value::Returned(account) {
                    client = Some(callee);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    types.sort_unstable();
    (types == [GUILD_VOICE, GUILD_STAGE_VOICE]).then_some((account?, client?))
}

fn locate(image: &Image) -> Result<Found, String> {
    let (open_row, navigation) = open_row(image)?;
    let vocal: Vec<(usize, (usize, usize))> = image
        .functions_in_file(NAV)
        .into_iter()
        .filter_map(|function| Some((function.0, vocal(image, function)?)))
        .collect();
    let [(is_vocal, (account, client))] = vocal[..] else {
        return Err(format!("voice channel check not unique ({} matches)", vocal.len()));
    };

    let (start, end) = image
        .function_bounds(navigation)
        .ok_or_else(|| format!("no function at the navigation {:#x}", navigation - image.base))?;
    let voice = image.functions_in_file(VOICE_OPS);
    let mut asked = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Some(callee) = direct(insn.op)
            && state.argument(0) == Value::Returned(Some(client))
            && state.argument(1) == Value::Argument(1)
            && voice.iter().any(|&(start, _)| start == callee)
        {
            asked.push(callee);
        }
        ControlFlow::Continue(())
    });
    asked.sort_unstable();
    asked.dedup();
    let [in_call] = asked[..] else {
        return Err(format!("call check not unique ({} matches)", asked.len()));
    };

    for (target, count, name) in [
        (open_row, 5, "row click"),
        (is_vocal, 3, "voice channel check"),
        (account, 1, "account"),
        (in_call, 2, "call check"),
    ] {
        arguments::forwards(image, target, count).map_err(|refusal| refusal.describe(name))?;
    }
    arguments::forwards_leaf(image, client, 1).map_err(|refusal| refusal.describe("client"))?;
    Ok(Found {
        open_row,
        is_vocal,
        account,
        client,
        in_call,
    })
}

/// Whether a click is the first of two on `channel`. The second one forgets the first.
fn is_first(held: &mut Option<(u64, Instant)>, channel: u64, now: Instant) -> bool {
    let second = held
        .take()
        .is_some_and(|(before, at)| before == channel && now.duration_since(at) <= DOUBLE_CLICK);
    if !second {
        *held = Some((channel, now));
    }
    !second
}

fn joins(found: &Found, workspace: *mut c_void, channel: u64, app: *mut c_void) -> bool {
    // SAFETY: the locator matched all four, and they get what Phoenix's own navigation passes them for this click.
    unsafe {
        let is_vocal: IsVocal = std::mem::transmute(found.is_vocal);
        let account: Get = std::mem::transmute(found.account);
        let client: Get = std::mem::transmute(found.client);
        let in_call: InCall = std::mem::transmute(found.in_call);
        is_vocal(workspace, channel, app) && !in_call(client(account(app)), channel)
    }
}

extern "C-unwind" fn open_row_detour(
    workspace: *mut c_void,
    channel: u64,
    how: usize,
    focus: *mut c_void,
    app: *mut c_void,
) {
    if ENABLED.load(Ordering::Relaxed)
        && let Some(found) = FOUND.get()
        && joins(found, workspace, channel, app)
        && is_first(
            &mut HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
            channel,
            Instant::now(),
        )
    {
        return;
    }
    // SAFETY: set before the entry is patched, and it takes the same arguments.
    let original: OpenRow = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(workspace, channel, how, focus, app);
}

fn hold(args: &Json) -> Result<Json, String> {
    let enabled = args[0].as_bool().ok_or("holdVoiceRowClicks expects a boolean")?;
    ENABLED.store(enabled, Ordering::Relaxed);
    Ok(Json::Null)
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("VoiceChatDoubleClick: off ({err})"),
    };
    let _ = FOUND.set(found);
    // SAFETY: the locator matched the entry and its five arguments, and it returns nothing.
    match unsafe { Hook::install(found.open_row, open_row_detour as *const () as usize, &ORIGINAL) } {
        Ok(hook) => std::mem::forget(hook),
        Err(err) => return format!("VoiceChatDoubleClick: off ({err})"),
    }
    natives::register("holdVoiceRowClicks", hold);
    format!(
        "VoiceChatDoubleClick: row clicks hooked at {:#x}",
        found.open_row - image.base
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_voice_row_click() {
        use crate::utils::pins::{Address, Pins};
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
            return;
        };
        let found = locate(&image).unwrap_or_else(|error| panic!("{error}"));
        let mut pins = Pins::open(&image, "voice_double_click");
        for (name, at) in [
            ("open_row", found.open_row),
            ("is_vocal", found.is_vocal),
            ("account", found.account),
            ("client", found.client),
            ("in_call", found.in_call),
        ] {
            pins.pin(name, Some(Address(at - image.base)));
        }
    }

    #[test]
    fn only_a_second_click_on_the_same_voice_row_in_time_joins() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut held = None;
        assert!(is_first(&mut held, 1, start));
        assert!(!is_first(&mut held, 1, after(200)));
        assert!(is_first(&mut held, 1, after(300)));
        assert!(is_first(&mut held, 2, after(400)));
        assert!(is_first(&mut held, 2, after(901)));
        assert!(!is_first(&mut held, 2, after(1401)));
    }
}
