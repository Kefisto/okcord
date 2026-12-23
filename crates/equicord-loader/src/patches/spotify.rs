// Phoenix pauses Spotify after 30 seconds of talking in a voice channel, and its presence builder leaves the Spotify
// activity out while you are idle. SpotifyCrack turns either off. Adapted from PhoeCord's locate/spotify.rs
// (GPL-3.0-or-later). It also has the account sync take every Spotify account for a Premium one, which is what
// listening along asks for.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use iced_x86::{FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register, RflagsBits};

use super::locate::{functions_referencing, x86_body, x86_code, x86_entry, x86_has_immediate};
use crate::api::settings_model;
use crate::utils::arguments::{self, Abi};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};

static AUTO_PAUSE: AtomicUsize = AtomicUsize::new(0);
static IDLE_TEST: OnceLock<Option<usize>> = OnceLock::new();

// `premium` is compared as two overlapping words.
const PREMIUM: [u64; 2] = [u32::from_le_bytes(*b"prem") as u64, u32::from_le_bytes(*b"mium") as u64];

const MOST_PREMIUM_TESTS: usize = 8;
const MOST_STEPS: usize = 400;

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

/// Code that answers whether the account is Premium.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// `sete r8` after `premium` was compared.
    Compared,
    /// `xor r32, r32` where the product is missing or not as long.
    No,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Answer {
    site: usize,
    kind: Kind,
    /// AL, CL or DL by its number.
    register: u8,
}

impl Answer {
    fn always(&self) -> Vec<u8> {
        // ASM: mov r8, 1, and a nop where there is room for one
        let mut code = vec![0xB0 + self.register, 0x01];
        if self.kind == Kind::Compared {
            code.push(0x90);
        }
        code
    }

    fn write(&self, image: &Image, code: &[u8]) -> Result<(), String> {
        // SAFETY: the site is the instruction the locator matched, and both ways to write it are as long.
        if unsafe { image.write(self.site, code) } {
            Ok(())
        } else {
            Err(format!("could not write {:#x}", self.site))
        }
    }
}

/// What the register of the answer holds on one way through the code.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Held {
    Other,
    Answer(usize),
    Stored,
    Gone,
}

/// The answers of the test that has the first half of `premium` at `word`. Every way through the code after the lookup
/// of the product has to store one of them as a byte, in one place, and nothing else may use it or its flags.
fn premium_answers(code: &[Instruction], word: usize) -> Option<Vec<Answer>> {
    let first = word
        - code[..word]
            .iter()
            .rev()
            .take_while(|ins| ins.mnemonic() != Mnemonic::Call)
            .count();
    let test = (word..code.len().min(word + 8)).find(|&at| code[at].mnemonic() == Mnemonic::Sete)?;
    let flag = code[test].op0_register();
    let register = [Register::AL, Register::CL, Register::DL]
        .iter()
        .position(|&of| of == flag)? as u8;
    let holder = flag.full_register();
    let says_no = |ins: &Instruction| {
        ins.mnemonic() == Mnemonic::Xor
            && ins.op0_register() == holder.full_register32()
            && ins.op1_register() == ins.op0_register()
    };
    let mut info = InstructionInfoFactory::new();
    let (mut answers, mut stores, mut unknown) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    // `mov` leaves the flags alone that `xor` sets, so they may not be read either.
    let mut ways = vec![(first, Held::Other, false)];
    let mut seen = BTreeSet::new();
    while let Some(way) = ways.pop() {
        if !seen.insert(way) {
            continue;
        }
        let (at, mut held, mut flags) = way;
        let ins = code.get(at).filter(|_| seen.len() < MOST_STEPS)?;
        if flags && ins.rflags_read() != 0 {
            return None;
        }
        flags &= ins.rflags_modified() & RflagsBits::ZF == 0;
        if matches!(held, Held::Other | Held::Answer(_)) && (at == test || says_no(ins)) {
            held = Held::Answer(at);
            flags |= at != test;
        } else if ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Memory && ins.op1_register() == flag {
            match held {
                Held::Answer(answer) if ins.memory_base().full_register() != holder => {
                    answers.insert(answer);
                    stores.insert(at);
                    held = Held::Stored;
                }
                Held::Other => {
                    unknown.insert(at);
                }
                _ => return None,
            }
        } else {
            let used = info.info(ins).used_registers().iter();
            let used: Vec<OpAccess> = used
                .filter(|used| used.register().full_register() == holder)
                .map(|used| used.access())
                .collect();
            let writes = !used.is_empty() && used.iter().all(|&access| access == OpAccess::Write);
            held = match held {
                Held::Answer(_) | Held::Stored if !used.is_empty() && !writes => return None,
                Held::Answer(_) if writes => Held::Other,
                Held::Stored if writes => Held::Gone,
                held => held,
            };
        }
        // `sete` leaves the rest of the register as it was, so no call after the store can take more than the answer.
        let ends = ins.mnemonic() == Mnemonic::Call && matches!(held, Held::Stored | Held::Gone);
        if ends || held == Held::Gone && !flags {
            continue;
        }
        let target = || {
            code.binary_search_by_key(&ins.near_branch_target(), Instruction::ip)
                .ok()
        };
        match ins.flow_control() {
            FlowControl::Next => ways.push((at + 1, held, flags)),
            FlowControl::UnconditionalBranch => ways.push((target()?, held, flags)),
            FlowControl::ConditionalBranch => ways.extend([(target()?, held, flags), (at + 1, held, flags)]),
            _ => return None,
        }
    }
    if stores.len() != 1 || !stores.is_disjoint(&unknown) || !answers.contains(&test) || answers.len() < 2 {
        return None;
    }
    let answers = answers.into_iter().map(|at| Answer {
        site: code[at].ip() as usize,
        kind: if at == test { Kind::Compared } else { Kind::No },
        register,
    });
    Some(answers.collect())
}

// The account sync and the Listen Along buttons read `product` from Spotify's profile and keep whether it is `premium`.
// Both words of the text are in the functions that got this code of ops-spotify.
fn locate_premium_tests(image: &Image) -> Result<Vec<Answer>, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let mut words = BTreeSet::new();
    let mut answers = BTreeSet::new();
    for (start, end) in image.functions_in_file(b"ops-spotify/src/spotify.rs") {
        let code = x86_code(image, start, end);
        for (at, pair) in code.windows(3).enumerate() {
            if !x86_has_immediate(&pair[0], PREMIUM[0]) || !x86_has_immediate(&pair[2], PREMIUM[1]) {
                continue;
            }
            let found = premium_answers(&code, at)
                .ok_or_else(|| format!("the Premium test at {:#x} is not as expected", pair[0].ip()))?;
            words.insert(pair[0].ip());
            answers.extend(found);
        }
    }
    if words.is_empty() || words.len() > MOST_PREMIUM_TESTS {
        return Err(format!("the Premium test was found {} times", words.len()));
    }
    Ok(answers.into_iter().collect())
}

// Spotify is asked once per connection, so on a start this goes in before Phoenix runs.
fn apply_premium_tests(image: &Image) -> Result<Option<usize>, String> {
    static WRITTEN: Mutex<Vec<(Answer, Vec<u8>)>> = Mutex::new(Vec::new());
    let mut written = WRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
    let unlock = settings_model::get_or("plugins.SpotifyCrack.enabled", false);
    if unlock == !written.is_empty() {
        return Ok(unlock.then_some(written.len()));
    }
    let restore = |written: &mut Vec<(Answer, Vec<u8>)>| {
        while let Some((answer, was)) = written.last() {
            answer.write(image, was)?;
            written.pop();
        }
        Ok(())
    };
    if !unlock {
        return restore(&mut written).map(|()| None);
    }
    for answer in locate_premium_tests(image)? {
        let always = answer.always();
        let was = image
            .read(answer.site, always.len())
            .ok_or("the Premium test left the image")?
            .to_vec();
        if let Err(error) = answer.write(image, &always) {
            return restore(&mut written).and(Err(error));
        }
        written.push((answer, was));
    }
    Ok(Some(written.len()))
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
    if key == "plugins.SpotifyCrack.enabled" {
        std::thread::spawn(|| {
            let applied = Image::host()
                .ok_or("host image not found".to_owned())
                .and_then(|image| apply_premium_tests(&image));
            if let Err(error) = applied {
                crate::log(&format!("SpotifyCrack: listen along {error}"));
            }
        });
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
    let pause = match pause {
        Ok(target) => format!("hooked the auto pause at {:#x}", target - image.base),
        Err(error) => format!("auto pause {error}"),
    };
    let premium = match apply_premium_tests(image) {
        Ok(Some(tests)) => format!("opened listen along at {tests} places"),
        Ok(None) => "listen along left alone".to_owned(),
        Err(error) => format!("listen along {error}"),
    };
    format!("SpotifyCrack: {pause}, {premium}")
}

#[cfg(test)]
mod tests {
    use iced_x86::{Decoder, DecoderOptions};

    use super::*;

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
            let premium = super::locate_premium_tests(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            if variable == "EQUICORD_TEST_PE" {
                assert!(pause.is_ok() && idle.is_ok(), "{pause:?} {idle:?}");
            }
            let at = |address: usize| crate::utils::pins::Address(address - image.base);
            let mut pins = crate::utils::pins::Pins::open(&image, "spotify");
            pins.pin("auto_pause", pause.ok().map(at));
            pins.pin("idle_test", idle.ok().map(at));
            let tests: Vec<&Answer> = premium.iter().filter(|answer| answer.kind == Kind::Compared).collect();
            // Each test says no by itself in two more places.
            assert_eq!(premium.len(), 3 * tests.len());
            for (n, test) in tests.iter().enumerate() {
                assert_eq!(image.read(test.site, 3), Some(&[0x0F, 0x94, 0xC0 + test.register][..]));
                pins.pin(&format!("premium_test_{n}"), Some(at(test.site)));
            }
            // Writing takes the write access of a page away on Linux, and this memory is freed again.
            if cfg!(windows) {
                let code = || -> Vec<_> { premium.iter().map(|answer| image.read(answer.site, 3)).collect() };
                let was: Vec<Vec<u8>> = code().into_iter().map(|code| code.unwrap().to_vec()).collect();
                let turn = |on: bool| {
                    settings_model::put("plugins.SpotifyCrack.enabled", serde_json::json!(on));
                    apply_premium_tests(&image)
                };
                assert_eq!(turn(true), Ok(Some(premium.len())));
                for (answer, now) in premium.iter().zip(code()) {
                    assert!(now.unwrap().starts_with(&answer.always()));
                }
                assert_eq!(turn(false), Ok(None));
                assert!(code().iter().zip(&was).all(|(now, was)| *now == Some(&was[..])));
            }
        }
    }

    /// The test as Phoenix has it, over a product with its text at 0x10 and its length at 0x18.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_free_account_counts_as_premium_while_the_answers_are_written_over() {
        // ASM: mov rax, rcx; test rax, rax; je no; xor ecx, ecx; cmp qword [rax + 0x18], 7; jne keep;
        // mov rax, [rax + 0x10]; mov ecx, "prem"; xor ecx, [rax]; mov edx, "mium"; xor edx, [rax + 3]; or edx, ecx;
        // sete cl; jmp keep; no: xor ecx, ecx; keep: lea rax, [rsp + 8]; mov [rax], cl; mov ecx, 0; test eax, eax;
        // movzx eax, byte [rsp + 8]; ret
        let code = [
            &b"\x48\x89\xC8\x48\x85\xC0\x74\x23\x31\xC9\x48\x83\x78\x18\x07\x75\x1C\x48\x8B\x40\x10"[..],
            b"\xB9prem\x33\x08\xBAmium\x33\x50\x03\x09\xCA\x0F\x94\xC1\xEB\x02\x31\xC9",
            b"\x48\x8D\x44\x24\x08\x88\x08\xB9\0\0\0\0\x85\xC0\x0F\xB6\x44\x24\x08\xC3",
        ]
        .concat();
        let memory = crate::utils::sys::alloc_exec(128);
        let put = |at: usize, bytes: &[u8]| {
            // SAFETY: the page is ours and nothing runs in it while it is written.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
        };
        put(memory, &code);
        // SAFETY: the code above takes one pointer and returns a byte.
        let premium: extern "win64" fn(Option<&[usize; 4]>) -> u8 = unsafe { std::mem::transmute(memory) };
        let product = |name: &'static str| [0, 0, name.as_ptr() as usize, name.len()];
        let ask = || {
            [
                premium(Some(&product("premium"))),
                premium(Some(&product("preview"))),
                premium(Some(&product("free"))),
                premium(None),
            ]
        };
        assert_eq!(ask(), [1, 0, 0, 0]);
        let decoded: Vec<Instruction> = Decoder::with_ip(64, &code, memory as u64, DecoderOptions::NONE)
            .into_iter()
            .collect();
        let word = decoded
            .iter()
            .position(|ins| x86_has_immediate(ins, PREMIUM[0]))
            .unwrap();
        let answers = premium_answers(&decoded, word).unwrap();
        assert_eq!(answers.len(), 3);
        for answer in &answers {
            put(answer.site, &answer.always());
        }
        assert_eq!(ask(), [1; 4]);
        // A second use of the answer refuses the whole test.
        let mut read_again = decoded.clone();
        let cleared = read_again.iter().position(|ins| x86_has_immediate(ins, 0)).unwrap();
        read_again[cleared] = decoded[cleared - 1];
        assert_eq!(premium_answers(&read_again, word), None);
    }
}
