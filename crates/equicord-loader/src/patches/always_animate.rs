// Every view that draws an emoji, a GIF or a sticker asks one small getter per account setting whether it plays, and
// the DM profile panel asks one gate whether its banner plays without the pointer on it. AlwaysAnimate makes the
// getters answer yes and the gate skip its hover test. The settings themselves stay as they are. Adapted from
// PhoeCord's locate/animate.rs (GPL-3.0-or-later). picture_urls.rs has the avatars, icons and banners.

use std::collections::BTreeSet;
use std::sync::Mutex;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, x86_body, x86_code, x86_has_immediate};
use crate::api::settings_model;
use crate::utils::arguments::{self, Abi};
use crate::utils::image::{Callees, Image};

const LARGEST_GETTER: usize = 0x60;
const LARGEST_HELPER: usize = 0x100;
const LARGEST_GATE: usize = 0x60;
const CALLS_BEFORE_ACTION: usize = 4;
const GATE_HEAD: usize = 12;

// ASM: push 1, pop rax, ret
const YES: [u8; 4] = [0x6a, 0x01, 0x58, 0xc3];
// ASM: push 0, pop rax, ret (a sticker setting of 0 is "always")
const ALWAYS: [u8; 4] = [0x6a, 0x00, 0x58, 0xc3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Flag,
    Stickers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Getters {
    emoji: usize,
    gifs: usize,
    stickers: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Patch {
    setting: &'static [&'static str],
    at: usize,
    original: Vec<u8>,
    playing: Vec<u8>,
}

static PATCHES: Mutex<Vec<Patch>> = Mutex::new(Vec::new());

fn argument(image: &Image, n: usize) -> Option<Register> {
    match (arguments::abi(image).ok()?, n) {
        (Abi::Win64, 0) => Some(Register::RCX),
        (Abi::Win64, 1) => Some(Register::RDX),
        (Abi::SysV, 0) => Some(Register::RDI),
        (Abi::SysV, 1) => Some(Register::RSI),
        _ => None,
    }
}

// A getter is a leaf without unwind data: it tests the pending copy of the settings behind its argument first and
// calls nothing.
fn getter(image: &Image, at: usize) -> Option<Kind> {
    let code = x86_code(image, at, at + LARGEST_GETTER);
    let mut reach = at as u64;
    let end = code.iter().position(|ins| {
        if ins.op0_kind() == OpKind::NearBranch64 {
            reach = reach.max(ins.near_branch_target());
        }
        ins.flow_control() == FlowControl::Return && ins.ip() >= reach
    })?;
    let code = &code[..=end];
    let first = code.first()?;
    let inside = at as u64..code[end].next_ip();
    let settings = argument(image, 0)?;
    if first.mnemonic() != Mnemonic::Cmp
        || first.op0_kind() != OpKind::Memory
        || first.memory_base() != settings
        || !x86_has_immediate(first, u64::MAX) && !x86_has_immediate(first, u64::from(u32::MAX))
        || first.len() < YES.len()
        || code.iter().any(|ins| match ins.flow_control() {
            FlowControl::Next | FlowControl::Return => false,
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                !inside.contains(&ins.near_branch_target())
            }
            _ => true,
        })
    {
        return None;
    }
    let compares = |value| {
        code.iter()
            .any(|ins| ins.mnemonic() == Mnemonic::Cmp && x86_has_immediate(ins, value))
    };
    if end > 0 && code[end - 1].mnemonic() == Mnemonic::Setne {
        Some(Kind::Flag)
    } else if compares(1) && compares(2) {
        Some(Kind::Stickers)
    } else {
        None
    }
}

fn site_in(image: &Image, text: &[u8], (start, end): (usize, usize)) -> Result<usize, String> {
    let sites: BTreeSet<usize> = image
        .find(text)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter(|site| (start..end).contains(site))
        .collect();
    match sites.into_iter().collect::<Vec<_>>()[..] {
        [site] => Ok(site),
        ref all => Err(format!(
            "{} not loaded once in the settings page ({} times)",
            String::from_utf8_lossy(text),
            all.len()
        )),
    }
}

// A row reads its setting's default through a helper of its own a few calls before it loads its action id.
fn getter_before(image: &Image, calls: &[(usize, usize)], after: usize, action: usize) -> Result<usize, String> {
    calls
        .iter()
        .rev()
        .filter(|&&(site, _)| (after..action).contains(&site))
        .take(CALLS_BEFORE_ACTION)
        .find_map(|&(_, helper)| {
            if getter(image, helper) == Some(Kind::Flag) {
                return Some(helper);
            }
            let (start, end) = image.function_bounds(helper)?;
            if start != helper || end - start > LARGEST_HELPER {
                return None;
            }
            let getters: BTreeSet<usize> = image
                .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
                .into_iter()
                .map(|(_, target)| target)
                .filter(|&target| getter(image, target) == Some(Kind::Flag))
                .collect();
            match getters.into_iter().collect::<Vec<_>>()[..] {
                [only] => Some(only),
                _ => None,
            }
        })
        .ok_or_else(|| format!("no setting is read before {:#x}", action - image.base))
}

fn locate_getters(image: &Image) -> Result<Getters, String> {
    let pages: Vec<usize> = functions_referencing(image, b"set-anim-emoji").into_iter().collect();
    let [page] = pages[..] else {
        return Err(format!(
            "the animated emoji row is not unique ({} matches)",
            pages.len()
        ));
    };
    let page = image.function_bounds(page).ok_or("the settings page has no bounds")?;
    let gif_action = site_in(image, b"set-gif", page)?;
    let emoji_action = site_in(image, b"set-anim-emoji", page)?;
    if gif_action > emoji_action {
        return Err("the GIF row comes after the emoji row".to_owned());
    }
    let calls = image.branches(page.0, page.1, Callees::DIRECT_AND_SLOT_CALLS);
    let gifs = getter_before(image, &calls, page.0, gif_action)?;
    let emoji = getter_before(image, &calls, gif_action, emoji_action)?;
    if gifs == emoji {
        return Err("the GIF and emoji rows read the same setting".to_owned());
    }
    let stickers: BTreeSet<usize> = calls
        .iter()
        .map(|&(_, target)| target)
        .filter(|&target| getter(image, target) == Some(Kind::Stickers))
        .collect();
    let [stickers] = stickers.into_iter().collect::<Vec<_>>()[..] else {
        return Err("the sticker setting is not read once".to_owned());
    };
    Ok(Getters { emoji, gifs, stickers })
}

// `or hover_only, off` right before the branch it decides. `test off, off` in its place leaves the branch to the off
// byte alone, as it is for every caller that does not pass hover_only.
fn hover_test(image: &Image, function: usize) -> Option<(usize, Vec<u8>)> {
    let ((start, end), body) = x86_body(image, function)?;
    if start != function || end - start > LARGEST_GATE {
        return None;
    }
    let calls: BTreeSet<usize> = image
        .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
        .into_iter()
        .map(|(_, target)| target)
        .collect();
    if calls.len() != 1 {
        return None;
    }
    let (policy, hover_only) = (argument(image, 0)?, argument(image, 1)?);
    let is_low = |register: Register| {
        register.is_gpr8() && !matches!(register, Register::AH | Register::BH | Register::CH | Register::DH)
    };
    let mut off = None;
    for (n, ins) in body.iter().take(GATE_HEAD).enumerate() {
        if ins.mnemonic() == Mnemonic::Mov
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_base() == policy
            && ins.memory_index() == Register::None
            && is_low(ins.op0_register())
        {
            off = Some(ins.op0_register());
        } else if ins.mnemonic() == Mnemonic::Or {
            let off = off?;
            let same = ins.op1_kind() == OpKind::Register
                && ins.op1_register() == off
                && ins.op0_register().full_register() == hover_only
                && is_low(ins.op0_register());
            if !same || body.get(n + 1).map(Instruction::mnemonic) != Some(Mnemonic::Je) {
                return None;
            }
            let number = off.full_register().number() as u8;
            let mut test = Vec::with_capacity(3);
            // ASM: test off8, off8
            if number >= 4 {
                test.push(if number >= 8 { 0x45 } else { 0x40 });
            }
            test.extend([0x84, 0xc0 | (number & 7) << 3 | (number & 7)]);
            if test.len() > ins.len() {
                return None;
            }
            test.resize(ins.len(), 0x90);
            return Some((ins.ip() as usize, test));
        }
    }
    None
}

fn locate_hover_gate(image: &Image) -> Result<(usize, Vec<u8>), String> {
    let headers: Vec<usize> = functions_referencing(image, b"profile-banner-now-")
        .into_iter()
        .collect();
    let [header] = headers[..] else {
        return Err(format!("the profile header is not unique ({} matches)", headers.len()));
    };
    let (start, end) = image
        .function_bounds(header)
        .ok_or("the profile header has no bounds")?;
    let callees: BTreeSet<usize> = image
        .branches(start, end, Callees::DIRECT_AND_SLOT_CALLS)
        .into_iter()
        .map(|(_, target)| target)
        .collect();
    let mut gates: Vec<(usize, Vec<u8>)> = callees
        .into_iter()
        .filter_map(|callee| hover_test(image, callee))
        .collect();
    match gates.len() {
        1 => Ok(gates.remove(0)),
        found => Err(format!("the banner's hover gate is not unique ({found} matches)")),
    }
}

fn plan(image: &Image) -> (Vec<Patch>, Vec<String>) {
    let (mut patches, mut refused) = (Vec::new(), Vec::new());
    let mut add = |setting, at: usize, playing: Vec<u8>| {
        if let Some(original) = image.read(at, playing.len()) {
            patches.push(Patch {
                setting,
                at,
                original: original.to_vec(),
                playing,
            });
        }
    };
    if image.arm64 {
        return (Vec::new(), vec!["arm64 is not supported yet".to_owned()]);
    }
    match locate_getters(image) {
        Ok(found) => {
            add(&["icons", "statusEmojis"], found.emoji, YES.to_vec());
            add(&["icons"], found.gifs, YES.to_vec());
            add(&["icons"], found.stickers, ALWAYS.to_vec());
        }
        Err(error) => refused.push(error),
    }
    match locate_hover_gate(image) {
        Ok((at, test)) => add(&["icons"], at, test),
        Err(error) => refused.push(error),
    }
    (patches, refused)
}

fn apply() {
    let on = settings_model::get_or("plugins.AlwaysAnimate.enabled", false);
    for patch in PATCHES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
        let wanted = on
            && patch
                .setting
                .iter()
                .any(|key| settings_model::get_or(&format!("plugins.AlwaysAnimate.{key}"), true));
        let bytes = if wanted { &patch.playing } else { &patch.original };
        // SAFETY: the bytes replace the start of the one instruction the locator matched, and are never longer.
        if !unsafe { crate::utils::sys::write_code(patch.at, bytes) } {
            crate::log(&format!("AlwaysAnimate: could not write {:#x}", patch.at));
        }
    }
}

fn setting_changed(key: &str) {
    if key.starts_with("plugins.AlwaysAnimate.") {
        apply();
    }
}

pub fn install(image: &Image) -> String {
    let (patches, refused) = plan(image);
    let sites: Vec<String> = patches
        .iter()
        .map(|patch| format!("{:#x}", patch.at - image.base))
        .collect();
    if !patches.is_empty() {
        *PATCHES.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = patches;
        if settings_model::get_or("plugins.AlwaysAnimate.enabled", false) {
            apply();
        }
        settings_model::on_change(setting_changed);
        crate::plugins::natives::register("alwaysAnimates", |_| Ok(true.into()));
    }
    format!(
        "AlwaysAnimate: {} sites ready ({}){}",
        sites.len(),
        sites.join(", "),
        refused.iter().map(|error| format!(", {error}")).collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_getters_and_the_hover_gate() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let found = locate_getters(&image);
            let gate = locate_hover_gate(&image);
            if variable == "EQUICORD_TEST_PE" {
                assert!(found.is_ok() && gate.is_ok(), "{found:?} {gate:?}");
            }
            let at = |address: usize| crate::utils::pins::Address(address - image.base);
            let found = found.ok();
            let mut pins = crate::utils::pins::Pins::open(&image, "always_animate");
            pins.pin("emoji", found.map(|found| at(found.emoji)));
            pins.pin("gifs", found.map(|found| at(found.gifs)));
            pins.pin("stickers", found.map(|found| at(found.stickers)));
            pins.pin("hover_gate", gate.ok().map(|(site, _)| at(site)));
            let (patches, _) = plan(&image);
            for patch in patches {
                assert_eq!(patch.original.len(), patch.playing.len());
                assert_ne!(patch.original, patch.playing);
            }
        }
    }
}
