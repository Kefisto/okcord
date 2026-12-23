//! What Phoenix's texts say in English. The menus are told apart by their English labels, and in another language every
//! text comes from one function that gets the English one and the key of the translation.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::functions_referencing;
use crate::api::SharedString;
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

const ARGUMENTS: usize = 5;
const LONGEST: usize = 256;
const MOST_TEXTS: usize = 20_000;
/// Keys of labels that only menus have.
const KEYS: [&[u8]; 3] = [b"COPY_ID_CHANNEL", b"CLOSE_DM", b"COPY_ID_UNKNOWN"];

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The English text a translation was made from last.
static ENGLISH: Mutex<Option<HashMap<Box<str>, Box<str>>>> = Mutex::new(None);

/// `text` in English, or itself when it is no translation.
pub(crate) fn english(text: String) -> String {
    let known = ENGLISH.lock().unwrap_or_else(|error| error.into_inner());
    match known.as_ref().and_then(|known| known.get(text.as_str())) {
        Some(english) => english.to_string(),
        None => text,
    }
}

fn remember(translated: &str, english: &str) {
    if translated.is_empty() || translated == english {
        return;
    }
    let mut known = ENGLISH.lock().unwrap_or_else(|error| error.into_inner());
    let known = known.get_or_insert_default();
    match known.get_mut(translated) {
        Some(old) if **old == *english => {}
        Some(old) => *old = english.into(),
        None => {
            if known.len() >= MOST_TEXTS {
                known.clear();
            }
            known.insert(translated.into(), english.into());
        }
    }
}

type Translate = extern "C-unwind" fn(*mut u8, usize, usize, u64, *const [usize; 2]) -> *mut u8;

extern "C-unwind" fn translate(out: *mut u8, key: usize, len: usize, hash: u64, english: *const [usize; 2]) -> *mut u8 {
    // SAFETY: the English text is borrowed for the call, and is read before Phoenix gets it.
    let [text, text_len] = if english.is_null() { [0; 2] } else { unsafe { *english } };
    // SAFETY: set before the entry is patched.
    let original: Translate = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let returned = original(out, key, len, hash, english);
    if text != 0 && (1..=LONGEST).contains(&text_len) {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the text outlives the call, and Phoenix just wrote the translation to `out`.
            let texts = unsafe {
                (
                    SharedString::bytes_at(out, LONGEST).map(std::str::from_utf8),
                    std::str::from_utf8(std::slice::from_raw_parts(text as *const u8, text_len)),
                )
            };
            if let (Ok(Ok(translated)), Ok(english)) = texts {
                remember(translated, english);
            }
        });
    }
    returned
}

fn is_key(image: &Image, at: usize, len: u64) -> bool {
    (4..=LONGEST as u64).contains(&len)
        && image
            .read(at, len as usize)
            .is_some_and(|key| key.iter().all(|byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_')))
}

/// The function that the menus hand a key, its length and its hash. Another one also takes values to put in the text.
fn locate(image: &Image) -> Result<usize, String> {
    let menus: BTreeSet<usize> = KEYS.iter().flat_map(|key| functions_referencing(image, key)).collect();
    let mut found: BTreeMap<usize, usize> = BTreeMap::new();
    for menu in menus {
        let Some((start, end)) = image.function_bounds(menu) else {
            continue;
        };
        flow::walk::<()>(image, start, end, |insn, state| {
            if let Op::Call(target) = insn.op
                && let Some(target) = crate::chat::called(image, target)
                && let (Value::Address(key), Value::Constant(len)) = (state.argument(1), state.argument(2))
                && matches!(state.argument(3), Value::Constant(hash) if hash > u64::from(u32::MAX))
                && is_key(image, key, len)
            {
                *found.entry(target).or_default() += 1;
            }
            ControlFlow::Continue(())
        });
    }
    let plain: Vec<usize> = found
        .keys()
        .copied()
        .filter(|&target| arguments::forwards(image, target, ARGUMENTS).is_ok())
        .collect();
    match plain[..] {
        [target] => Ok(target),
        _ => Err(format!("translation function not unique ({found:x?})")),
    }
}

pub fn install(image: &Image) -> String {
    if cfg!(not(target_arch = "x86_64")) {
        return "translations: off (the function is only read on x86-64)".to_owned();
    }
    let installed = locate(image).and_then(|target| {
        // SAFETY: the function returns the pointer it writes to, and the detour forwards all it takes.
        let hook = unsafe { Hook::install(target, translate as *const () as usize, &ORIGINAL) }?;
        std::mem::forget(hook);
        Ok(target)
    });
    match installed {
        Ok(target) => format!("translations: hooked at {:#x}", target - image.base),
        Err(error) => format!("translations: off ({error})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_translation_function() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let target = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            Pins::open(&image, "translations").pin("translate", Address(target - image.base));
        }
    }

    #[test]
    fn a_translation_leads_back_to_the_text_it_was_made_from_last() {
        remember("Редактировать test", "Edit");
        remember("Редактировать test", "Edit Message");
        remember("Same test", "Same test");
        assert_eq!(english("Редактировать test".to_owned()), "Edit Message");
        assert_eq!(english("Same test".to_owned()), "Same test");
    }
}
