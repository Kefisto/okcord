//! Holds the first click on a voice or stage channel row, for VoiceChatDoubleClick.
//!
//! Phoenix shows a call before it asks the gateway for it, so the click has to be held before it does anything. A row
//! opens its channel through the navigation other ways to a channel share, which joins a call only when it is told to.
//! Nothing but a row tells it, so a join from a menu, an invite or a plugin is never held.

use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value as Json;

use crate::plugins::natives;
use crate::utils::arguments::{self, Abi};
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Cond, Condition, Op, Operand, Target};

const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const GUILD_VOICE: i64 = 2;
const GUILD_STAGE_VOICE: i64 = 13;
const CORE: &[u8] = b"discord-desktop-workspace/src/nav/nav_core.rs";
const NAV: &[u8] = b"discord-desktop-workspace/src/nav.rs";
const VOICE_OPS: &[u8] = b"client/src/ops/voice.rs";

type Navigate = extern "C-unwind" fn(*mut c_void, u64, bool, *mut c_void, *mut c_void);
type IsVocal = extern "C-unwind" fn(*mut c_void, u64, *mut c_void) -> bool;
type Get = extern "C-unwind" fn(*mut c_void) -> *mut c_void;
type InCall = extern "C-unwind" fn(*mut c_void, u64) -> bool;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FOUND: OnceLock<Found> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static HELD: Mutex<Option<(u64, Instant)>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Found {
    /// Opens a channel: workspace, channel, whether it may join the call, focus, app.
    navigation: usize,
    /// The one caller that lets `navigation` join, on behalf of a clicked row.
    #[cfg_attr(not(test), allow(dead_code))]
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

/// How `function` asks whether `client` is in the call of the channel it opens, when it skips that unless its third
/// argument is set. `State` drops a bool that is copied as 32 bits, so the registers that hold it are kept here.
fn asks_before_joining(image: &Image, function: (usize, usize), client: usize, voice: &[usize]) -> Option<usize> {
    let mut may_join = flow::argument_registers(Abi::Win64)[2].bit();
    let (mut tested, mut skipped_to) = (false, None);
    flow::walk(image, function.0, function.1, |insn, state| {
        match insn.op {
            Op::Branch(target) if tested && insn.condition == Some(Condition::Flags(Cond::Equal)) => {
                skipped_to = Some(target);
            }
            Op::Call(Target::Direct(callee))
                if skipped_to.is_some_and(|target| target > insn.at)
                    && voice.contains(&callee)
                    && state.argument(0) == Value::Returned(Some(client))
                    && state.argument(1) == Value::Argument(1) =>
            {
                return ControlFlow::Break(callee);
            }
            Op::Call(_) => may_join &= flow::preserved(Abi::Win64),
            _ => {}
        }
        tested = matches!(insn.op, Op::Compare { lhs: Operand::Reg(lhs), rhs: Operand::Reg(rhs) }
            if lhs == rhs && may_join & lhs.bit() != 0);
        if insn.mem.is_none() && insn.reads != 0 && insn.reads & !may_join == 0 {
            may_join |= insn.writes;
        } else {
            may_join &= !insn.writes;
        }
        ControlFlow::Continue(())
    })
}

/// Whether something takes the address of `function`, so its callers are not all known.
fn has_unseen_callers(image: &Image, function: usize) -> bool {
    !image.lea_refs(function).is_empty() || !image.pointer_refs(function).is_empty()
}

/// The one function that lets `navigation` join. All others have to forbid it, and only the row listener may call it,
/// or a click could not be told from them.
fn open_row(image: &Image, navigation: usize) -> Result<usize, String> {
    let sites = image.callers(navigation);
    let mut functions: Vec<(usize, usize)> = sites.iter().filter_map(|&site| image.function_bounds(site)).collect();
    functions.sort_unstable();
    functions.dedup();
    let (mut joining, mut forbidding) = (Vec::new(), 0);
    for (start, end) in functions {
        flow::walk::<()>(image, start, end, |insn, state| {
            if sites.contains(&insn.at) {
                match state.argument(2) {
                    Value::Constant(0) => forbidding += 1,
                    Value::Constant(1) => joining.push(start),
                    _ => {}
                }
            }
            ControlFlow::Continue(())
        });
    }
    let [row] = joining[..] else {
        return Err(format!("row click not unique ({} matches)", joining.len()));
    };
    if forbidding + 1 != sites.len() || has_unseen_callers(image, navigation) {
        return Err("a caller of the navigation may join on its own".into());
    }
    if image.only_caller(row).is_none() || has_unseen_callers(image, row) {
        return Err("more than the row click opens channels to join them".into());
    }
    Ok(row)
}

fn locate(image: &Image) -> Result<Found, String> {
    let vocal: Vec<(usize, (usize, usize))> = image
        .functions_in_file(NAV)
        .into_iter()
        .filter_map(|function| Some((function.0, vocal(image, function)?)))
        .collect();
    let [(is_vocal, (account, client))] = vocal[..] else {
        return Err(format!("voice channel check not unique ({} matches)", vocal.len()));
    };

    let voice: Vec<usize> = image
        .functions_in_file(VOICE_OPS)
        .iter()
        .map(|&(start, _)| start)
        .collect();
    let navigations: Vec<(usize, usize)> = image
        .functions_in_file(CORE)
        .into_iter()
        .filter_map(|function| Some((function.0, asks_before_joining(image, function, client, &voice)?)))
        .collect();
    let [(navigation, in_call)] = navigations[..] else {
        return Err(format!("navigation not unique ({} matches)", navigations.len()));
    };
    let open_row = open_row(image, navigation)?;

    for (target, count, name) in [
        (navigation, 5, "navigation"),
        (is_vocal, 3, "voice channel check"),
        (account, 1, "account"),
        (in_call, 2, "call check"),
    ] {
        arguments::forwards(image, target, count).map_err(|refusal| refusal.describe(name))?;
    }
    arguments::forwards_leaf(image, client, 1).map_err(|refusal| refusal.describe("client"))?;
    Ok(Found {
        navigation,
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

extern "C-unwind" fn navigate(
    workspace: *mut c_void,
    channel: u64,
    may_join: bool,
    focus: *mut c_void,
    app: *mut c_void,
) {
    if may_join
        && ENABLED.load(Ordering::Relaxed)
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
    let original: Navigate = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(workspace, channel, may_join, focus, app);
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
    match unsafe { Hook::install(found.navigation, navigate as *const () as usize, &ORIGINAL) } {
        Ok(hook) => std::mem::forget(hook),
        Err(err) => return format!("VoiceChatDoubleClick: off ({err})"),
    }
    natives::register("holdVoiceRowClicks", hold);
    format!(
        "VoiceChatDoubleClick: row clicks hooked at {:#x}",
        found.navigation - image.base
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
