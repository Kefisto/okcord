// The games Phoenix sees running. Its game mode asks for them after every change and leaves out the hidden ones and the
// launchers, so the getter behind it knows about a change before anything is sent to Discord. Plugins get
// `equicord:running-games` when the number of games changes.

use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use serde_json::json;

use crate::patches::locate::{functions_referencing, x86_code};
use crate::utils::arguments;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};

const MOST_GAMES: usize = 256;
const LARGEST_GAME: usize = 0x1000;
const NEVER: usize = usize::MAX;

static FOUND: OnceLock<Found> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static RUNNING: AtomicUsize = AtomicUsize::new(NEVER);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
    getter: usize,
    size: usize,
    left_out: [usize; 2],
}

// `mov r8, [games + n + a]; or r8, [games + n + b]; test r8, 1`, the two flags that take a game out.
fn flags(code: &[Instruction]) -> Option<(usize, [usize; 2])> {
    code.windows(3).enumerate().find_map(|(at, window)| {
        let [read, or, test] = window else { return None };
        let byte = |ins: &Instruction| {
            (ins.op0_register().is_gpr8() && ins.op1_kind() == OpKind::Memory && ins.memory_size().size() == 1)
                .then(|| (ins.memory_base(), ins.memory_index(), ins.memory_displacement64()))
        };
        let ((base, index, a), (other_base, other_index, b)) = (byte(read)?, byte(or)?);
        let flag = read.op0_register();
        let fits = matches!(read.mnemonic(), Mnemonic::Mov | Mnemonic::Movzx)
            && or.mnemonic() == Mnemonic::Or
            && test.mnemonic() == Mnemonic::Test
            && (base, index) == (other_base, other_index)
            && or.op0_register() == flag
            && test.op0_register() == flag
            && test.op1_kind() == OpKind::Immediate8
            && test.immediate(1) == 1
            && a != b;
        fits.then_some((at, [a as usize, b as usize]))
    })
}

fn locate(image: &Image) -> Result<Found, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let mut found = BTreeSet::new();
    for function in functions_referencing(image, b"GameModeRunningGame") {
        let Some((start, end)) = image.function_bounds(function) else {
            continue;
        };
        let code = x86_code(image, start, end);
        let Some((at, left_out)) = flags(&code) else {
            continue;
        };
        // The loop steps to the next game with `lea` or `add`.
        let size = code[at..].iter().take(10).find_map(|ins| match ins.mnemonic() {
            Mnemonic::Lea if ins.memory_index() == Register::None => Some(ins.memory_displacement64() as usize),
            Mnemonic::Add if ins.op1_kind() != OpKind::Register && ins.op1_kind() != OpKind::Memory => {
                Some(ins.immediate(1) as usize)
            }
            _ => None,
        });
        let getter = image
            .branches(start, code[at].ip() as usize, Callees::DIRECT_AND_SLOT_CALLS)
            .last()
            .map(|&(_, getter)| getter);
        if let (Some(size), Some(getter)) = (size, getter) {
            found.insert((getter, size, left_out));
        }
    }
    let [(getter, size, left_out)] = found.into_iter().collect::<Vec<_>>()[..] else {
        return Err("no single function looks for a running game".to_owned());
    };
    if size == 0 || size > LARGEST_GAME || left_out.iter().any(|&flag| flag >= size) {
        return Err(format!("a running game is not laid out as expected ({size:#x})"));
    }
    // It copies the games out of the store, one at a time.
    let (start, end) = image
        .function_bounds(getter)
        .filter(|&(start, _)| start == getter)
        .ok_or("the running games have no bounds")?;
    let copies = x86_code(image, start, end).iter().any(|ins| {
        ins.mnemonic() == Mnemonic::Add
            && ins.op1_kind() == OpKind::Immediate32to64
            && ins.immediate(1) as usize == size
    });
    if !copies {
        return Err("the running games are not copied as expected".to_owned());
    }
    arguments::forwards(image, getter, 2).map_err(|refusal| refusal.describe("running games"))?;
    Ok(Found { getter, size, left_out })
}

/// How many of the games of a `Vec` are shown, None when it does not look like one.
fn count(games: *const [usize; 3], found: &Found) -> Option<usize> {
    // SAFETY: the getter just wrote its Vec of games there, as capacity, pointer and length.
    let [_, ptr, len] = unsafe { games.read() };
    if len == 0 {
        return Some(0);
    }
    if len > MOST_GAMES || !crate::utils::sys::is_plausible_ptr(ptr) {
        return None;
    }
    let shown = |game: usize| {
        found.left_out.iter().all(|flag| {
            // SAFETY: both flags are bytes inside a game, and the Vec holds `len` of them.
            let flag = unsafe { ((ptr + game * found.size + flag) as *const u8).read() };
            flag & 1 == 0
        })
    };
    Some((0..len).filter(|&game| shown(game)).count())
}

fn seen(running: usize) {
    if RUNNING.swap(running, Ordering::AcqRel) != running {
        crate::bridge::dispatch_event("equicord:running-games", json!({ "count": running }));
    }
}

extern "C-unwind" fn detour(out: *const [usize; 3], client: usize) -> usize {
    // SAFETY: set before the entry is patched, and the locator checked that the getter reads two arguments.
    let original: extern "C-unwind" fn(*const [usize; 3], usize) -> usize =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let result = original(out, client);
    if let Some(running) = FOUND.get().and_then(|found| count(out, found)) {
        seen(running);
    }
    result
}

fn running_games(_args: &serde_json::Value) -> Result<serde_json::Value, String> {
    Ok(match RUNNING.load(Ordering::Acquire) {
        NEVER => serde_json::Value::Null,
        running => json!(running),
    })
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("running games: {error}"),
    };
    let _ = FOUND.set(found);
    // SAFETY: the target takes the Vec it writes and the client, and the detour forwards both.
    match unsafe { Hook::install(found.getter, detour as *const () as usize, &ORIGINAL) } {
        Ok(hook) => {
            std::mem::forget(hook);
            crate::plugins::natives::register("runningGames", running_games);
            format!("running games: hooked at {:#x}", found.getter - image.base)
        }
        Err(error) => format!("running games: hook failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hidden_game_and_a_launcher_do_not_count() {
        let found = Found {
            getter: 0,
            size: 8,
            left_out: [4, 5],
        };
        let games: [[u8; 8]; 3] = [
            [9, 9, 9, 9, 0, 0, 9, 9],
            [0, 0, 0, 0, 1, 0, 0, 0],
            [0, 0, 0, 0, 0, 1, 0, 0],
        ];
        let games = Box::leak(Box::new(games));
        let vec = [3, games.as_ptr() as usize, 3];
        assert_eq!(count(&vec, &found), Some(1));
        assert_eq!(count(&[0, 8, 0], &found), Some(0));
        assert_eq!(count(&[1, 8, MOST_GAMES + 1], &found), None);
    }

    #[test]
    fn locates_the_running_games() {
        use crate::utils::pins::{Address, Pins, Size};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let found = locate(&image);
            if variable == "EQUICORD_TEST_PE" {
                assert!(found.is_ok(), "{found:?}");
            } else {
                println!("{variable}: {found:x?}");
            }
            let mut pins = Pins::open(&image, "running_games");
            pins.pin(
                "getter",
                found.as_ref().ok().map(|found| Address(found.getter - image.base)),
            );
            pins.pin("game_size", found.as_ref().ok().map(|found| Size(found.size)));
        }
    }
}
