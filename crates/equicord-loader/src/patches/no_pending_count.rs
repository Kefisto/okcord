// The counts of pending friend and message requests. Two tallies sort the relationships by type, one for friends and one
// for game friends, with the incoming requests in their second word. The Friends row's count, the Home button's count
// and badge and the app badge add those words up themselves, so each of their calls gets a tally without them. The
// Friends page asks only one tally and keeps its Pending tab. The message requests count also decides whether the DM
// list has a Message Requests row, so only the Home count and the number on that row lose it.
// PhoeCord (GPL-3.0-or-later) found the counts, see its locate/counts.rs.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::functions_referencing;
use crate::api::settings_model;
use crate::utils::arguments::forwards;
use crate::utils::flow::{self, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image, Slots, Survivors, choose};
use crate::utils::ops::{Op, Target};

const SMALL_BYTES: usize = 0x100;
const INCOMING: usize = 1;

static TALLIES: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static MESSAGE_REQUESTS: AtomicUsize = AtomicUsize::new(0);
static ROW_BADGE: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, PartialEq)]
struct Found {
    tallies: [usize; 2],
    /// Which tally each call asks.
    sums: Vec<(usize, usize)>,
    message_requests: usize,
    home: usize,
    row_badge: usize,
    row: usize,
}

fn calls(image: &Image, function: usize) -> Vec<(usize, usize, [Value; 2])> {
    let Some((start, end)) = image.function_bounds(function) else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        let target = match insn.op {
            Op::Call(Target::Direct(at)) => Some(at),
            Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InCode),
            _ => None,
        };
        calls.extend(target.map(|target| (insn.at, target, [state.argument(0), state.argument(1)])));
        ControlFlow::Continue(())
    });
    calls
}

fn small(image: &Image, function: usize) -> bool {
    image
        .function_bounds(function)
        .is_some_and(|(start, end)| end - start <= SMALL_BYTES)
}

fn callers(image: &Image, function: usize) -> BTreeSet<usize> {
    image
        .callers(function)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect()
}

fn row(image: &Image, id: &[u8]) -> Result<usize, String> {
    let rows: Vec<usize> = functions_referencing(image, id).into_iter().collect();
    let name = String::from_utf8_lossy(id);
    let [row] = rows[..] else {
        return Err(format!("{name} has {} builders, expected 1", rows.len()));
    };
    Ok(row)
}

fn locate(image: &Image) -> Result<Found, String> {
    let friends: BTreeSet<usize> = image
        .callees(row(image, b"dm-friends-row")?, Callees::CALLS)
        .into_iter()
        .collect();
    // The row's count makes only the two tallies, each into its own stack slot from the store it was given.
    let (counter, tallies) = choose(friends, Survivors::One, |counter| {
        if !small(image, counter) {
            return Err("not a count".to_owned());
        }
        match calls(image, counter)[..] {
            [
                (_, first, [Value::Stack(_), Value::Argument(0)]),
                (_, second, [Value::Stack(_), Value::Argument(0)]),
            ] if first != second => Ok((counter, [first, second])),
            _ => Err(format!("{:#x} adds no two tallies", counter - image.base)),
        }
    })
    .named("friend requests count")?;
    for tally in tallies {
        forwards(image, tally, 2).map_err(|refusal| refusal.describe("relationship tally"))?;
    }
    let sums: BTreeSet<usize> = callers(image, tallies[0])
        .intersection(&callers(image, tallies[1]))
        .copied()
        .collect();
    if !sums.contains(&counter) {
        return Err("the friend requests count does not call its tallies".to_owned());
    }
    let requests_row = row(image, b"dm-message-requests-link")?;
    let row_calls = calls(image, requests_row);
    let counted: BTreeSet<usize> = row_calls.iter().map(|&(_, target, _)| target).collect();
    // The Home count adds the message requests, the one count it shares with their row.
    let (message_requests, home) = choose(sums.iter().copied(), Survivors::One, |sum| {
        let shared: Vec<(usize, usize)> = calls(image, sum)
            .into_iter()
            .filter(|&(_, target, [store, _])| {
                !tallies.contains(&target) && counted.contains(&target) && store == Value::Argument(0)
            })
            .map(|(site, target, _)| (target, site))
            .collect();
        match shared[..] {
            [only] => Ok(only),
            _ => Err(format!("{:#x} shares {} counts", sum - image.base, shared.len())),
        }
    })
    .named("message requests count")?;
    forwards(image, message_requests, 1).map_err(|refusal| refusal.describe("message requests count"))?;
    let (row_badge, row) = choose(row_calls, Survivors::One, |(site, target, [_, count])| {
        if count != Value::Returned(Some(message_requests)) || !small(image, target) {
            return Err("takes no count".to_owned());
        }
        forwards(image, target, 3).map_err(|refusal| refusal.describe("message requests badge"))?;
        Ok((target, site))
    })
    .named("message requests badge")?;
    Ok(Found {
        tallies,
        sums: sums
            .into_iter()
            .flat_map(|sum| calls(image, sum))
            .filter_map(|(site, target, _)| Some((site, tallies.iter().position(|&tally| tally == target)?)))
            .collect(),
        message_requests,
        home,
        row_badge,
        row,
    })
}

fn hides(setting: &str) -> bool {
    settings_model::get_or("plugins.NoPendingCount.enabled", false)
        && settings_model::get_or(&format!("plugins.NoPendingCount.{setting}"), true)
}

extern "C-unwind" fn tally<const WHICH: usize>(out: *mut u64, store: *const c_void) -> *mut u64 {
    // SAFETY: set before the calls are replaced. A tally fills its output, at least five words, and returns it.
    unsafe {
        let original: extern "C-unwind" fn(*mut u64, *const c_void) -> *mut u64 =
            std::mem::transmute(TALLIES[WHICH].load(Ordering::Acquire));
        let filled = original(out, store);
        if hides("hideFriendRequestsCount") {
            out.add(INCOMING).write(0);
        }
        filled
    }
}

extern "C-unwind" fn home_requests(store: *const c_void) -> u32 {
    if hides("hideMessageRequestsCount") {
        return 0;
    }
    // SAFETY: set before the call is replaced.
    let original: extern "C-unwind" fn(*const c_void) -> u32 =
        unsafe { std::mem::transmute(MESSAGE_REQUESTS.load(Ordering::Acquire)) };
    original(store)
}

extern "C-unwind" fn row_badge(out: usize, count: u32, selected: usize) -> usize {
    let count = if hides("hideMessageRequestsCount") { 0 } else { count };
    // SAFETY: set before the call is replaced, and the builder takes these three arguments.
    let original: extern "C-unwind" fn(usize, u32, usize) -> usize =
        unsafe { std::mem::transmute(ROW_BADGE.load(Ordering::Acquire)) };
    original(out, count, selected)
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("NoPendingCount: {err}"),
    };
    TALLIES[0].store(found.tallies[0], Ordering::Release);
    TALLIES[1].store(found.tallies[1], Ordering::Release);
    MESSAGE_REQUESTS.store(found.message_requests, Ordering::Release);
    ROW_BADGE.store(found.row_badge, Ordering::Release);
    let detours = [tally::<0> as *const () as usize, tally::<1> as *const () as usize];
    let sites = found
        .sums
        .iter()
        .map(|&(site, which)| (site, found.tallies[which], detours[which]))
        .chain([
            (found.home, found.message_requests, home_requests as *const () as usize),
            (found.row, found.row_badge, row_badge as *const () as usize),
        ]);
    for (site, target, detour) in sites {
        if let Err(err) = replace_direct_call(image, site, target, detour, || Ok(())) {
            return format!("NoPendingCount: call at {:#x}: {err}", site - image.base);
        }
    }
    format!(
        "NoPendingCount: replaced {} tally calls, the Home count at {:#x} and the row badge at {:#x}",
        found.sums.len(),
        found.home - image.base,
        found.row - image.base
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_pending_counts() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image);
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "no_pending_count");
            pins.pin("home", found.as_ref().ok().map(|found| at(found.home)));
            let Ok(found) = found.inspect_err(|error| println!("{variable}: {error}")) else {
                continue;
            };
            pins.list("tallies", found.tallies.map(at));
            pins.list("sums", found.sums.iter().map(|&(site, _)| at(site)));
            pins.pin("message_requests", at(found.message_requests));
            pins.pin("row_badge", at(found.row_badge));
            pins.pin("row", at(found.row));
        }
    }
}
