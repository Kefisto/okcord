// Phoenix pauses Spotify after 30 seconds of talking in a voice channel, and its presence builder leaves the Spotify
// activity out while you are idle. SpotifyCrack turns either off. Adapted from PhoeCord's locate/spotify.rs
// (GPL-3.0-or-later).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, x86_body, x86_code, x86_entry};
use crate::api::settings_model;
use crate::utils::arguments::{self, Abi};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};

static AUTO_PAUSE: AtomicUsize = AtomicUsize::new(0);
static IDLE_TEST: OnceLock<Option<usize>> = OnceLock::new();

const CALLS_TO_BUILDER: usize = 4;
const LARGEST_ON_THE_WAY: usize = 0x800;

const CMP_REGISTERS: u8 = 0x39;
const TEST_REGISTERS: u8 = 0x85;

fn slot(ins: &Instruction) -> Option<(Register, u64)> {
    (0..ins.op_count())
        .any(|op| ins.op_kind(op) == OpKind::Memory)
        .then(|| (ins.memory_base(), ins.memory_displacement64()))
}

// Skipping the pause is only safe while each caller lends its own local and drops it itself after the call.
fn locate_auto_pause(image: &Image) -> Result<usize, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let found: Vec<usize> = functions_referencing(image, b"spotify: playback auto paused")
        .into_iter()
        .collect();
    let [target] = found[..] else {
        return Err(format!("not unique ({} matches)", found.len()));
    };
    let first = match arguments::abi(image) {
        Ok(Abi::Win64) => Register::RCX,
        Ok(Abi::SysV) => Register::RDI,
        _ => return Err("unknown calling convention".to_owned()),
    };
    let sites = image.callers(target);
    if sites.is_empty() {
        return Err("no direct callers".to_owned());
    }
    for site in sites {
        let caller = image.function_start(site).ok_or("a caller has no bounds")?;
        let (_, body) = x86_body(image, caller).ok_or("a caller has no bounds")?;
        let at = body
            .iter()
            .position(|ins| ins.ip() == site as u64)
            .filter(|&at| at > 0)
            .ok_or("a call does not decode")?;
        let lent = &body[at - 1];
        // Linux lends a slot at the bottom of the frame with `mov rdi, rsp`.
        let lent = match lent.mnemonic() {
            Mnemonic::Lea if lent.op0_register() == first => slot(lent),
            Mnemonic::Mov if lent.op0_register() == first && lent.op1_register() == Register::RSP => {
                Some((Register::RSP, 0))
            }
            _ => None,
        };
        let Some(lent) = lent else {
            return Err(format!("the call at {:#x} lends no local", site - image.base));
        };
        let dropped = body[at + 1..].iter().take(3).any(|ins| {
            slot(ins) == Some(lent)
                || ins.mnemonic() == Mnemonic::Mov && lent == (Register::RSP, 0) && ins.op1_register() == Register::RSP
        });
        if !dropped {
            return Err(format!("the call at {:#x} gives its argument away", site - image.base));
        }
    }
    x86_entry(image, target, 1)
}

// The frame below the return address, and where `lea rbp, [rsp + n]` puts the frame pointer above rsp.
fn frame(code: &[Instruction]) -> Option<(u64, Option<u64>)> {
    let mut size = 0;
    for (n, ins) in code.iter().enumerate() {
        match ins.mnemonic() {
            Mnemonic::Push => size += 8,
            Mnemonic::Sub if ins.op0_register() == Register::RSP && ins.op1_kind() != OpKind::Register => {
                let base = code
                    .get(n + 1)
                    .filter(|lea| lea.mnemonic() == Mnemonic::Lea && lea.op0_register() == Register::RBP)
                    .map(Instruction::memory_displacement64);
                return Some((size + ins.immediate(1), base));
            }
            _ => return None,
        }
    }
    None
}

// The builder returns through its first argument, takes the idle state second (`idle` at 0, `idle_since` at 8) and
// whether Spotify is shown sixth. It keeps the activity while `idle_since == 0 && shown`.
fn is_idle_test(image: &Image, site: usize, abi: Abi) -> bool {
    let [test, set, and, ..] = x86_code(image, site, site + 24)[..] else {
        return false;
    };
    let (since, flag) = (test.op0_register(), set.op0_register());
    if test.mnemonic() != Mnemonic::Test
        || !since.is_gpr64()
        || test.op1_kind() != OpKind::Register
        || test.op1_register() != since
        || set.mnemonic() != Mnemonic::Sete
        || and.mnemonic() != Mnemonic::And
        || and.op0_register() != flag
    {
        return false;
    }
    let Some(((start, _), body)) = image.function_start(site).and_then(|start| x86_body(image, start)) else {
        return false;
    };
    let shown = match abi {
        Abi::Win64 => {
            and.op1_kind() == OpKind::Memory
                && and.memory_index() == Register::None
                && frame(&body).is_some_and(|(size, base)| {
                    // The return address, 32 bytes of home space, then the fifth argument.
                    let sixth = size + 0x30;
                    match and.memory_base() {
                        Register::RSP => and.memory_displacement64() == sixth,
                        Register::RBP => {
                            base.is_some_and(|base| and.memory_displacement64() == sixth.wrapping_sub(base))
                        }
                        _ => false,
                    }
                })
        }
        Abi::SysV => and.op1_kind() == OpKind::Register && and.op1_register().full_register() == Register::R9,
        Abi::Arm64 => false,
    };
    if !shown || start >= site {
        return false;
    }
    let mut holders = vec![if abi == Abi::Win64 {
        Register::RDX
    } else {
        Register::RSI
    }];
    let (mut idle, mut idle_since) = (false, false);
    for ins in body.iter().take_while(|ins| ins.ip() < site as u64) {
        if let Some((base, offset)) = slot(ins)
            && ins.mnemonic() != Mnemonic::Lea
            && holders.contains(&base)
            && ins.memory_index() == Register::None
        {
            idle |= offset == 0 && ins.memory_size().size() == 1;
            idle_since |= offset == 8 && ins.memory_size().size() == 8;
        }
        let written = ins.op0_register();
        if ins.mnemonic() == Mnemonic::Mov
            && ins.op1_kind() == OpKind::Register
            && holders.contains(&ins.op1_register())
            && written.is_gpr64()
        {
            holders.push(written);
        } else if ins.op0_kind() == OpKind::Register
            && !matches!(ins.mnemonic(), Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Push)
        {
            holders.retain(|&holder| holder != written.full_register());
        }
    }
    idle && idle_since
}

// The builder is reached from the functions of ops/presence.rs that send the presence.
fn locate_idle_test(image: &Image) -> Result<usize, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("presence builder"))?;
    let mut frontier: Vec<(usize, usize)> = image.functions_in_file(b"ops/presence.rs");
    if frontier.is_empty() {
        return Err("no function of ops/presence.rs".to_owned());
    }
    let mut seen: BTreeSet<usize> = frontier.iter().map(|&(start, _)| start).collect();
    let mut sites = BTreeSet::new();
    for depth in 0..CALLS_TO_BUILDER {
        let mut next = Vec::new();
        for (start, end) in frontier {
            if depth > 0 && end - start > LARGEST_ON_THE_WAY {
                continue;
            }
            for (_, callee) in image.branches(start, end, Callees::DIRECT_AND_SLOT_CALLS) {
                let Some(bounds) = image.function_bounds(callee).filter(|&(start, _)| start == callee) else {
                    continue;
                };
                if seen.insert(callee) {
                    next.push(bounds);
                }
            }
        }
        for &(start, end) in &next {
            if end - start <= LARGEST_ON_THE_WAY {
                sites.extend(
                    x86_code(image, start, end)
                        .iter()
                        .filter(|ins| ins.mnemonic() == Mnemonic::Test)
                        .map(|ins| ins.ip() as usize)
                        .filter(|&site| is_idle_test(image, site, abi)),
                );
            }
        }
        frontier = next;
    }
    match sites.into_iter().collect::<Vec<_>>()[..] {
        [site] => Ok(site),
        ref all => Err(format!("the idle test is not unique ({} matches)", all.len())),
    }
}

extern "C-unwind" fn auto_pause_detour(player: usize) {
    if settings_model::get_or("plugins.SpotifyCrack.enabled", false)
        && settings_model::get_or("plugins.SpotifyCrack.noSpotifyAutoPause", true)
    {
        return;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(usize) = unsafe { std::mem::transmute(AUTO_PAUSE.load(Ordering::Acquire)) };
    original(player);
}

fn keeps_activity() -> bool {
    settings_model::get_or("plugins.SpotifyCrack.enabled", false)
        && settings_model::get_or("plugins.SpotifyCrack.keepSpotifyActivityOnIdle", false)
}

// `cmp r, r` always sets the zero flag, so the activity depends on `shown` alone.
fn apply_idle_test() {
    // Each change of a setting comes on a thread of its own, the last one to get here writes the current value.
    static APPLYING: Mutex<()> = Mutex::new(());
    let _applying = APPLYING.lock().unwrap_or_else(PoisonError::into_inner);
    let keep = keeps_activity();
    if !keep && IDLE_TEST.get().is_none() {
        return;
    }
    let site = IDLE_TEST.get_or_init(|| {
        let found = Image::host()
            .ok_or("host image not found".to_owned())
            .and_then(|image| locate_idle_test(&image));
        match found {
            Ok(site) => Some(site),
            Err(error) => {
                crate::log(&format!("SpotifyCrack: {error}"));
                None
            }
        }
    });
    let Some(site) = *site else {
        return;
    };
    let opcode = if keep { CMP_REGISTERS } else { TEST_REGISTERS };
    // SAFETY: the site is the one `test r64, r64` the locator matched, and `cmp` has the same operand bytes.
    if !unsafe { crate::utils::sys::write_code(site + 1, &[opcode]) } {
        crate::log(&format!("SpotifyCrack: could not write {site:#x}"));
    }
}

fn setting_changed(key: &str) {
    if key == "plugins.SpotifyCrack.enabled" || key == "plugins.SpotifyCrack.keepSpotifyActivityOnIdle" {
        std::thread::spawn(apply_idle_test);
    }
}

pub fn install(image: &Image) -> String {
    let pause = locate_auto_pause(image).and_then(|target| {
        // SAFETY: the target takes one argument that every caller only lends, and the detour forwards it.
        let hook = unsafe { Hook::install(target, auto_pause_detour as *const () as usize, &AUTO_PAUSE) }?;
        std::mem::forget(hook);
        Ok(target)
    });
    settings_model::on_change(setting_changed);
    std::thread::spawn(apply_idle_test);
    match pause {
        Ok(target) => format!("SpotifyCrack: hooked the auto pause at {:#x}", target - image.base),
        Err(error) => format!("SpotifyCrack: auto pause {error}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_pause_and_the_idle_test() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let pause = super::locate_auto_pause(&image);
            let idle = super::locate_idle_test(&image);
            if variable == "EQUICORD_TEST_PE" {
                assert!(pause.is_ok() && idle.is_ok(), "{pause:?} {idle:?}");
            }
            let at = |address: usize| crate::utils::pins::Address(address - image.base);
            let mut pins = crate::utils::pins::Pins::open(&image, "spotify");
            pins.pin("auto_pause", pause.ok().map(at));
            pins.pin("idle_test", idle.ok().map(at));
        }
    }
}
