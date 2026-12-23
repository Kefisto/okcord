// Phoenix has its own overrides for experiments, which its staff page sets. Every kind of experiment is read through one
// function that looks for an override first and then writes an outcome that holds nothing but the variant. A plugin can
// answer for an experiment by its id with the same outcome, and like an override it is not reported.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use serde_json::Value;

use super::locate::{x86_code, x86_entry};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::sys::is_plausible_ptr;

const FILE: &[u8] = b"ops/apex_exposure.rs";
const LONGEST_ID: usize = 160;
const MOST_ANSWERS: usize = 64;
const FEWEST_KINDS: usize = 3;
const LARGEST_GETTER: usize = 0x400;
const AFTER_CALL: usize = 12;
const CALLS_TO_LOOKUP: usize = 3;
/// Where an `Option<Assignment>` has its niche: none at all, and one that is not to be reported.
const NONE: u64 = -2i64 as u64;
const QUIET: u64 = -1i64 as u64;

const OUTCOME: usize = 0xc8;
const OVERRIDDEN: u64 = 2;
/// The variant's place in an overridden entry of Phoenix's own maps.
const ENTRY_VARIANT: u64 = 0x10;
const VARIANT: u64 = 0x80;
/// What the lookup writes for an override besides the variant and its fifth and sixth argument.
const FIXED: [(u64, u64, usize); 4] = [(0x10, 2, 8), (0x60, u64::MAX, 8), (0x70, 1, 1), (0x78, OVERRIDDEN, 8)];

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ANSWERS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
static ANSWERING: AtomicBool = AtomicBool::new(false);

fn compares(ins: &Instruction, value: u64) -> bool {
    ins.mnemonic() == Mnemonic::Cmp && immediate(ins) == Some(value)
}

fn immediate(ins: &Instruction) -> Option<u64> {
    let kind = ins.op1_kind();
    (!matches!(kind, OpKind::Register | OpKind::Memory) && ins.op_count() == 2).then(|| ins.immediate(1))
}

/// The read a typed getter makes: it hands its own place as the fourth argument, right before the call, and tells the
/// answers apart by the two values of the niche.
fn read_of(image: &Image, (start, end): (usize, usize)) -> Option<usize> {
    let code = x86_code(image, start, end);
    let calls = image.branches(start, end, Callees::DIRECT_AND_SLOT_CALLS);
    code.iter().enumerate().find_map(|(at, ins)| {
        if ins.mnemonic() != Mnemonic::Lea || ins.op0_register() != Register::R9 || !ins.is_ip_rel_memory_operand() {
            return None;
        }
        let call = at
            + code[at..]
                .iter()
                .take(8)
                .position(|ins| ins.mnemonic() == Mnemonic::Call)?;
        let tells = |value: u64, within: usize| code[call + 1..].iter().take(within).any(|ins| compares(ins, value));
        let site = code[call].ip() as usize;
        calls
            .iter()
            .find(|&&(from, _)| from == site && tells(NONE, AFTER_CALL) && tells(QUIET, 3 * AFTER_CALL))
            .map(|&(_, read)| read)
    })
}

/// How the lookup takes its arguments after the outcome and the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// The id's text and length, the unit, the key and a flag.
    Text,
    /// A pointer to the id's text, length and hash, the unit, the key and a flag. Newer builds.
    Name,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
    lookup: usize,
    shape: Shape,
}

/// Finds what an override leaves in the outcome: the fixed words, then the unit at 0 and the key at 8.
fn writes_override(code: &[Instruction]) -> Option<Shape> {
    // The function's frame, the return address and the home space are below the fifth argument.
    let pushed = code.iter().take_while(|ins| ins.mnemonic() == Mnemonic::Push).count() as u64 * 8;
    let fifth = code
        .iter()
        .take(16)
        .find(|ins| ins.mnemonic() == Mnemonic::Sub && ins.op0_register() == Register::RSP)
        .and_then(immediate)
        .map(|size| pushed + size + 0x28)?;
    let kept = |argument: Register| {
        code.iter()
            .take(24)
            .find(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == argument)
            .map(Instruction::op0_register)
    };
    let out = kept(Register::RCX)?;
    // The outcome is built in the frame and copied out as a whole: `lea rdx, [rsp + n]; mov r8d, size`.
    let bases = code.windows(2).filter_map(|pair| {
        (pair[0].mnemonic() == Mnemonic::Lea
            && pair[0].op0_register() == Register::RDX
            && pair[0].memory_base() == Register::RSP
            && pair[1].op0_register() == Register::R8D
            && immediate(&pair[1]) == Some(OUTCOME as u64))
        .then(|| pair[0].memory_displacement64())
    });
    let bases: BTreeSet<u64> = bases.collect();
    let loaded_from = |register: Register, slot: u64| {
        code.iter().any(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_register() == register
                && ins.op1_kind() == OpKind::Memory
                && ins.memory_base() == Register::RSP
                && ins.memory_displacement64() == slot
        })
    };
    let name_is_read = [0, 8].iter().all(|&offset| {
        code.iter().take(24).any(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op1_kind() == OpKind::Memory
                && ins.memory_base() == Register::R8
                && ins.memory_index() == Register::None
                && ins.memory_displacement64() == offset
                && ins.memory_size().size() == 8
        })
    });
    let builds = |at: usize, base: u64| {
        let stores: Vec<&Instruction> = code[at + 1..]
            .iter()
            .take_while(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Memory)
            .collect();
        let into = |offset: u64| {
            stores
                .iter()
                .find(|ins| ins.memory_base() == Register::RSP && ins.memory_displacement64() == base + offset)
        };
        let register = |offset: u64| into(offset).map(|ins| ins.op1_register());
        let fixed = FIXED.iter().all(|&(offset, value, size)| {
            let mask = u64::MAX >> (64 - 8 * size);
            into(offset).is_some_and(|ins| {
                ins.memory_size().size() == size && immediate(ins).is_some_and(|found| found & mask == value & mask)
            })
        });
        if stores.len() != FIXED.len() + 3 || !fixed || register(VARIANT) != Some(code[at].op0_register()) {
            return None;
        }
        let (unit, key) = (register(0)?, register(8)?);
        if loaded_from(unit, fifth) && loaded_from(key, fifth + 8) {
            Some(Shape::Text)
        } else if kept(Register::R9) == Some(unit) && loaded_from(key, fifth) && name_is_read {
            Some(Shape::Name)
        } else {
            None
        }
    };
    let ends = code.iter().any(|ins| {
        ins.mnemonic() == Mnemonic::Mov
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_base() == out
            && ins.memory_displacement64() == OUTCOME as u64
            && ins.memory_size().size() == 8
            && immediate(ins) == Some(OVERRIDDEN)
    });
    if !ends {
        return None;
    }
    code.iter().enumerate().find_map(|(at, ins)| {
        (ins.mnemonic() == Mnemonic::Movsxd
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_displacement64() == ENTRY_VARIANT)
            .then(|| bases.iter().find_map(|&base| builds(at, base)))
            .flatten()
    })
}

fn locate(image: &Image) -> Result<Found, String> {
    let reads: Vec<usize> = image
        .functions_in_file(FILE)
        .into_iter()
        .filter(|&(start, end)| end - start <= LARGEST_GETTER)
        .filter_map(|bounds| read_of(image, bounds))
        .collect();
    let distinct: BTreeSet<usize> = reads.iter().copied().collect();
    let [read] = distinct.into_iter().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "the experiments are not read in one place ({} getters)",
            reads.len()
        ));
    };
    if reads.len() < FEWEST_KINDS {
        return Err(format!("only {} kinds of experiments are read", reads.len()));
    }
    let mut seen = BTreeSet::from([read]);
    let mut frontier = vec![read];
    let mut found = Vec::new();
    for _ in 0..CALLS_TO_LOOKUP {
        let callees: Vec<usize> = frontier
            .drain(..)
            .flat_map(|function| image.callees(function, Callees::DIRECT_AND_SLOT_CALLS))
            .filter(|&callee| image.function_start(callee) == Some(callee) && seen.insert(callee))
            .collect();
        for callee in callees {
            let Some((start, end)) = image.function_bounds(callee) else {
                continue;
            };
            if let Some(shape) = writes_override(&x86_code(image, start, end)) {
                found.push(Found { lookup: callee, shape });
            }
            frontier.push(callee);
        }
    }
    let [found] = found[..] else {
        return Err("no single function looks for the override of an experiment".to_owned());
    };
    let arguments = match found.shape {
        Shape::Text => 7,
        Shape::Name => 6,
    };
    x86_entry(image, found.lookup, arguments)?;
    Ok(found)
}

/// The variant a plugin set for the experiment whose id is the `len` bytes at `text`.
///
/// # Safety
///
/// `text` and `len` are live text.
unsafe fn answer(text: usize, len: usize) -> Option<u64> {
    if !ANSWERING.load(Ordering::Acquire) || text < 0x10000 || len == 0 || len > LONGEST_ID {
        return None;
    }
    // SAFETY: the caller's promise, and the length was checked.
    let id = std::str::from_utf8(unsafe { std::slice::from_raw_parts(text as *const u8, len) }).ok()?;
    ANSWERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()?
        .get(id)
        .copied()
}

/// Writes the outcome of an override.
///
/// # Safety
///
/// `out` holds the lookup's result, which is `OUTCOME` bytes and its tag.
unsafe fn write_override(out: usize, variant: u64, unit: usize, key: usize) {
    // SAFETY: the caller's promise, and the locator matched each of these stores in the lookup.
    unsafe {
        let word = |offset: u64| (out + offset as usize) as *mut u64;
        word(0).write(unit as u64);
        word(8).write(key as u64);
        word(VARIANT).write(variant);
        for (offset, value, size) in FIXED {
            if size == 1 {
                word(offset).cast::<u8>().write(value as u8);
            } else {
                word(offset).write(value);
            }
        }
        word(OUTCOME as u64).write(OVERRIDDEN);
    }
}

type ByText = extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize) -> usize;
type ByName = extern "C-unwind" fn(usize, usize, *const (usize, usize), usize, usize, usize) -> usize;

extern "C-unwind" fn by_text(
    out: usize,
    state: usize,
    text: usize,
    len: usize,
    unit: usize,
    key: usize,
    flag: usize,
) -> usize {
    // SAFETY: the lookup takes the id as its third and fourth argument and returns the outcome it writes to the first.
    if let Some(variant) = unsafe { answer(text, len) }.filter(|_| is_plausible_ptr(out)) {
        unsafe { write_override(out, variant, unit, key) };
        return out;
    }
    // SAFETY: set before the entry is patched, and the locator checked that the lookup reads seven arguments.
    let original: ByText = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(out, state, text, len, unit, key, flag)
}

extern "C-unwind" fn by_name(
    out: usize,
    state: usize,
    name: *const (usize, usize),
    unit: usize,
    key: usize,
    flag: usize,
) -> usize {
    if ANSWERING.load(Ordering::Acquire) && is_plausible_ptr(name as usize) && is_plausible_ptr(out) {
        // SAFETY: the lookup reads the id's text and length out of its third argument and returns the outcome it
        // writes to the first.
        unsafe {
            let (text, len) = name.read();
            if let Some(variant) = answer(text, len) {
                write_override(out, variant, unit, key);
                return out;
            }
        }
    }
    // SAFETY: set before the entry is patched, and the locator checked that the lookup reads six arguments.
    let original: ByName = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(out, state, name, unit, key, flag)
}

fn set(args: &Value) -> Result<Value, String> {
    let id = args[0]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= LONGEST_ID)
        .ok_or("setExperiment: argument 1 is not the id of an experiment")?;
    let variant = match &args[1] {
        Value::Null => None,
        variant => Some(
            variant
                .as_u64()
                .filter(|&variant| variant < 1000)
                .ok_or("setExperiment: argument 2 is not a variant")?,
        ),
    };
    let mut answers = ANSWERS.lock().unwrap_or_else(PoisonError::into_inner);
    let answers = answers.get_or_insert_default();
    match variant {
        Some(_) if answers.len() >= MOST_ANSWERS && !answers.contains_key(id) => {
            return Err("setExperiment: too many experiments are set".to_owned());
        }
        Some(variant) => {
            answers.insert(id.to_owned(), variant);
        }
        None => {
            answers.remove(id);
        }
    }
    ANSWERING.store(!answers.is_empty(), Ordering::Release);
    Ok(Value::Bool(true))
}

pub fn install(image: &Image) -> String {
    let Found { lookup, shape } = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("experiments: {error}"),
    };
    let detour = match shape {
        Shape::Text => by_text as *const () as usize,
        Shape::Name => by_name as *const () as usize,
    };
    // SAFETY: the detour of this shape forwards every argument the lookup takes.
    match unsafe { Hook::install(lookup, detour, &ORIGINAL) } {
        Ok(hook) => {
            std::mem::forget(hook);
            crate::plugins::natives::register("setExperiment", set);
            format!("experiments: hooked the lookup at {:#x}", lookup - image.base)
        }
        Err(error) => format!("experiments: hook failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_set_experiment_is_answered_like_an_override_and_others_are_left_alone() {
        let asked = |id: &'static str| (id.as_ptr() as usize, id.len());
        let (mine, other) = (asked("2026-01-made-up"), asked("2026-01-made-up-too"));
        // SAFETY: both are live texts, and `out` holds an outcome and its tag.
        unsafe {
            assert_eq!(answer(mine.0, mine.1), None);
            set(&json!(["2026-01-made-up", 3])).unwrap();
            assert_eq!((answer(mine.0, mine.1), answer(other.0, other.1)), (Some(3), None));
            let mut out = [0u64; OUTCOME / 8 + 1];
            let at = out.as_mut_ptr() as usize;
            assert_eq!(by_text(at, 0, mine.0, mine.1, 1, 9, 0), at);
            let mut expected = [0u64; OUTCOME / 8 + 1];
            expected[..3].copy_from_slice(&[1, 9, 2]);
            expected[0x60 / 8] = u64::MAX;
            expected[0x70 / 8] = 1;
            expected[0x78 / 8..=0x80 / 8].copy_from_slice(&[2, 3]);
            expected[OUTCOME / 8] = 2;
            assert_eq!(out, expected);
            out.fill(0);
            assert_eq!(by_name(at, 0, &mine, 1, 9, 0), at);
            assert_eq!(out, expected);
            set(&json!(["2026-01-made-up", null])).unwrap();
            assert_eq!(answer(mine.0, mine.1), None);
        }
        assert!(set(&json!(["2026-01-made-up", "1"])).is_err());
        assert!(set(&json!(["", 1])).is_err());
    }

    #[test]
    fn locates_the_experiment_lookup() {
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
            return;
        };
        if image.arm64 {
            return;
        }
        let found = locate(&image).unwrap_or_else(|error| panic!("{error}"));
        // The experiments plugins turn on by name.
        for id in [
            &b"2026-09-desktop-voice-message-recording"[..],
            b"2026-11-media-picture-in-picture",
        ] {
            assert!(!image.find(id).is_empty(), "{}", String::from_utf8_lossy(id));
        }
        crate::utils::pins::Pins::open(&image, "experiments").address("lookup", found.lookup);
    }
}
