// The connecting screen asks one function for the tip under "Did you know", again each time it draws. LoadingQuotes
// answers with a quote in its place. The screen shows before plugins run, so the quotes are picked here. Adapted from
// PhoeCord's locate/loading_tip.rs and hooks/loading_tip.rs (GPL-3.0-or-later).

use std::collections::BTreeSet;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, PoisonError, RwLock};

use iced_x86::{Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, x86_body, x86_entry, x86_has_immediate};
use crate::api::{ARC_TAG, SharedString, settings_model};
use crate::utils::arguments::{self, Abi};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::intern::Interner;

const PRESETS: &str = include_str!("../../../../plugins/loadingQuotes/quotes.txt");
const NO_QUOTES: &str = "Did you really disable all loading quotes? What a buffoon you are...";
const MOST_TIPS: u64 = 1000;
const HEAD: usize = 24;
const PLAIN: u64 = 0;

/// What the function writes: a tag and the text. Tag 1 is a tip with key bindings in it.
#[repr(C)]
struct Tip {
    tag: u64,
    text: SharedString,
}

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static TIPS: AtomicUsize = AtomicUsize::new(0);
static QUOTES: RwLock<Vec<&'static str>> = RwLock::new(Vec::new());
static SEED: LazyLock<u64> = LazyLock::new(|| RandomState::new().hash_one(0));
static TEXTS: Interner = Interner::new("loading quotes", 4096, 1 << 20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
    pick: usize,
    tips: usize,
}

fn locate(image: &Image) -> Result<Found, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let one = |text: &[u8], what: &str| -> Result<usize, String> {
        match functions_referencing(image, text).into_iter().collect::<Vec<_>>()[..] {
            [only] => Ok(only),
            ref all => Err(format!("{what} not unique ({} matches)", all.len())),
        }
    };
    let screen = one(b"LOADING_DID_YOU_KNOW", "the connecting screen is")?;
    let pick = one(b"ACCESSIBILITY_LOADING_TIP_13", "the tips are")?;
    let callers: BTreeSet<usize> = image
        .callers(pick)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    if callers != BTreeSet::from([screen]) {
        return Err("the tips are asked for outside the connecting screen".to_owned());
    }
    let (start, end) = image
        .function_bounds(screen)
        .ok_or("the connecting screen has no bounds")?;
    let calls = image.branches(start, end, Callees::DIRECT_AND_SLOT_CALLS);
    let asked: Vec<usize> = (0..calls.len()).filter(|&n| calls[n].1 == pick).collect();
    let [asked] = asked[..] else {
        return Err("the connecting screen does not ask for one tip".to_owned());
    };
    let draw = calls.get(asked + 1).ok_or("nothing draws the tip")?.1;

    let (out, index) = match arguments::abi(image) {
        Ok(Abi::Win64) => (Register::RCX, Register::RDX),
        Ok(Abi::SysV) => (Register::RDI, Register::RSI),
        _ => return Err("unknown calling convention".to_owned()),
    };
    let (_, body) = x86_body(image, pick).ok_or("the tips have no bounds")?;
    let head = &body[..body.len().min(HEAD)];
    let last = head
        .iter()
        .find(|ins| {
            ins.mnemonic() == Mnemonic::Cmp && ins.op0_register() == index && ins.op1_kind() != OpKind::Register
        })
        .map(|ins| ins.immediate(1))
        .filter(|&last| last < MOST_TIPS)
        .ok_or("the tips are not picked by index")?;
    let kept = head
        .iter()
        .find(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == out && ins.op0_register().is_gpr64())
        .map(|ins| ins.op0_register())
        .ok_or("the tip is not written through the first argument")?;
    let writes: BTreeSet<u64> = body
        .iter()
        .filter(|ins| ins.op0_kind() == OpKind::Memory && ins.memory_base() == kept)
        .map(|ins| ins.memory_displacement64())
        .collect();
    let size = core::mem::size_of::<Tip>() as u64;
    if !writes.contains(&0) || !writes.contains(&(size - 8)) || writes.iter().any(|&at| at >= size) {
        return Err("a tip is not laid out as expected".to_owned());
    }
    // It tells the two kinds apart by the tag, and frees a text only when it owns memory.
    let (_, draws) = x86_body(image, draw).ok_or("the tip's drawing has no bounds")?;
    let reads_tag = draws.iter().take(HEAD).any(|ins| {
        ins.mnemonic() == Mnemonic::Cmp
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_base() == out
            && ins.memory_displacement64() == 0
            && x86_has_immediate(ins, 1)
    });
    let frees = draws.iter().any(|ins| {
        ins.mnemonic() == Mnemonic::Cmp
            && ins.op0_kind() == OpKind::Memory
            && ins.memory_size().size() == 1
            && x86_has_immediate(ins, ARC_TAG.into())
    });
    if !reads_tag || !frees {
        return Err("a tip is not drawn as expected".to_owned());
    }
    Ok(Found {
        pick: x86_entry(image, pick, 2)?,
        tips: last as usize + 1,
    })
}

fn quotes(additional: &str, delimiter: &str, presets: bool) -> Vec<String> {
    let mut quotes: Vec<String> = Vec::new();
    if presets {
        quotes.extend(
            PRESETS
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_owned),
        );
    }
    let split: Vec<&str> = if delimiter.is_empty() {
        vec![additional]
    } else {
        additional.split(delimiter).collect()
    };
    quotes.extend(split.into_iter().filter(|quote| !quote.is_empty()).map(str::to_owned));
    quotes
}

fn read_settings() {
    let mut picked = Vec::new();
    if settings_model::get_or("plugins.LoadingQuotes.enabled", false) {
        let text = |key: &str, default: &str| {
            settings_model::value(&format!("plugins.LoadingQuotes.{key}"))
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| default.to_owned())
        };
        let mut wanted = quotes(
            &text("additionalQuotes", ""),
            &text("additionalQuotesDelimiter", "|"),
            settings_model::get_or("plugins.LoadingQuotes.enablePluginPresetQuotes", true),
        );
        let own = settings_model::get_or("plugins.LoadingQuotes.enableDiscordPresetQuotes", false);
        TIPS.store(
            if own { TIPS_FOUND.load(Ordering::Relaxed) } else { 0 },
            Ordering::Relaxed,
        );
        if wanted.is_empty() && !own {
            wanted.push(NO_QUOTES.to_owned());
        }
        picked.extend(wanted.iter().filter_map(|quote| TEXTS.get(quote).ok()));
    }
    *QUOTES.write().unwrap_or_else(PoisonError::into_inner) = picked;
}

static TIPS_FOUND: AtomicUsize = AtomicUsize::new(0);

fn setting_changed(key: &str) {
    if key.starts_with("plugins.LoadingQuotes.") {
        read_settings();
    }
}

// One answer per index for the whole launch, the screen asks again on every frame.
fn choose(seed: u64, index: usize, quotes: usize, tips: usize) -> Option<usize> {
    if quotes == 0 {
        return None;
    }
    let mut mixed = seed ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed ^= mixed >> 27;
    let at = (mixed % (quotes + tips) as u64) as usize;
    (at < quotes).then_some(at)
}

extern "C-unwind" fn detour(out: *mut Tip, index: usize) -> *mut Tip {
    let quote = {
        let quotes = QUOTES.read().unwrap_or_else(PoisonError::into_inner);
        choose(*SEED, index, quotes.len(), TIPS.load(Ordering::Relaxed)).map(|at| quotes[at])
    };
    if let Some(quote) = quote {
        // SAFETY: the caller passes room for a tip that nothing has written yet, laid out as the locator checked.
        unsafe {
            out.write(Tip {
                tag: PLAIN,
                text: SharedString::new(quote),
            });
        }
        return out;
    }
    // SAFETY: set before the entry is patched.
    let original: extern "C-unwind" fn(*mut Tip, usize) -> *mut Tip =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(out, index)
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("LoadingQuotes: {error}"),
    };
    TIPS_FOUND.store(found.tips, Ordering::Relaxed);
    read_settings();
    settings_model::on_change(setting_changed);
    // SAFETY: the locator checked the arguments and the layout of what the function writes.
    match unsafe { Hook::install(found.pick, detour as *const () as usize, &ORIGINAL) } {
        Ok(hook) => {
            std::mem::forget(hook);
            format!(
                "LoadingQuotes: hooked the {} tips at {:#x}",
                found.tips,
                found.pick - image.base
            )
        }
        Err(error) => format!("LoadingQuotes: hook failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_tips() {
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
            }
            let mut pins = crate::utils::pins::Pins::open(&image, "loading_quotes");
            pins.pin(
                "pick",
                found
                    .as_ref()
                    .ok()
                    .map(|found| crate::utils::pins::Address(found.pick - image.base)),
            );
            pins.pin("tips", found.ok().map(|found| crate::utils::pins::Count(found.tips)));
        }
    }

    #[test]
    fn a_quote_is_written_as_a_plain_tip() {
        let mut out = std::mem::MaybeUninit::<[usize; 4]>::uninit();
        *QUOTES.write().unwrap() = vec!["a loading quote that is longer than the inline text"];
        let returned = detour(out.as_mut_ptr().cast(), 3);
        assert_eq!(returned as usize, out.as_ptr() as usize);
        // SAFETY: the detour wrote all four words.
        let text = unsafe {
            assert_eq!(out.assume_init()[0], 0);
            SharedString::bytes_at(out.as_ptr().cast::<u8>().add(8), 100).unwrap()
        };
        QUOTES.write().unwrap().clear();
        assert_eq!(text, b"a loading quote that is longer than the inline text");
    }

    #[test]
    fn quotes_come_from_the_presets_and_the_delimited_text() {
        assert_eq!(quotes("a|b||c", "|", false), ["a", "b", "c"]);
        assert_eq!(quotes("a|b", "", false), ["a|b"]);
        let presets = quotes("", "|", true);
        assert!(presets.len() > 20 && presets.iter().all(|quote| !quote.starts_with('#')));
    }

    #[test]
    fn a_choice_is_stable_and_shares_with_discords_tips() {
        assert_eq!(choose(1, 2, 0, 10), None);
        assert_eq!(choose(9, 4, 5, 0), choose(9, 4, 5, 0));
        let kept = (0..1000).filter(|&index| choose(7, index, 50, 50).is_none()).count();
        assert!((300..700).contains(&kept), "{kept}");
    }
}
