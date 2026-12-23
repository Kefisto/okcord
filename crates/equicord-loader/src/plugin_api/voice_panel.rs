// The panel over your account while you are in a call. One function builds it from a model, and the line under "Voice
// Connected" is a text of that model. A plugin can put something in front of it, which is there for as long as the
// panel is built and gone from the model right after.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use serde_json::Value;

use crate::api::SharedString;
use crate::patches::locate::{functions_referencing, x86_code};
use crate::utils::arguments::{self, Abi};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

const LINK: &[u8] = b"rtc-channel-link";
const MOST_TEXT: usize = 512;
const LARGEST_MODEL: u64 = 0x1000;
const HEAD: usize = 40;

static FOUND: OnceLock<Found> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static PREFIX: Mutex<Option<String>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Found {
    panel: usize,
    channel: usize,
}

/// The register a 24 byte text is copied out of, for `mov r, [text + 0x10]` followed by `movups xmm, [text]`.
fn copied_text(code: &[Instruction]) -> Option<Register> {
    let plain = |ins: &Instruction, size: usize, at: u64| {
        (ins.op1_kind() == OpKind::Memory
            && ins.memory_index() == Register::None
            && ins.memory_size().size() == size
            && ins.memory_displacement64() == at)
            .then(|| ins.memory_base())
    };
    code.windows(3).find_map(|window| {
        let end = plain(&window[0], 8, 0x10).filter(|_| window[0].mnemonic() == Mnemonic::Mov)?;
        window[1..]
            .iter()
            .any(|ins| {
                matches!(ins.mnemonic(), Mnemonic::Movups | Mnemonic::Movupd | Mnemonic::Movdqu)
                    && plain(ins, 16, 0) == Some(end)
            })
            .then_some(end)
    })
}

fn locate(image: &Image) -> Result<Found, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let first = match arguments::abi(image) {
        Ok(Abi::Win64) => Register::RCX,
        Ok(Abi::SysV) => Register::RDI,
        _ => return Err("unknown calling convention".to_owned()),
    };
    let [panel] = functions_referencing(image, LINK).into_iter().collect::<Vec<_>>()[..] else {
        return Err("no single function builds the voice panel".to_owned());
    };
    let (start, end) = image.function_bounds(panel).ok_or("the voice panel has no bounds")?;
    let code = x86_code(image, start, end);
    let kept = code
        .iter()
        .take(HEAD)
        .position(|ins| ins.mnemonic() == Mnemonic::Mov && ins.op1_register() == first && ins.op0_register().is_gpr64())
        .ok_or("the voice panel does not keep its model")?;
    let model = code[kept].op0_register();
    let named: BTreeSet<usize> = image.find(LINK).into_iter().flat_map(|at| image.lea_refs(at)).collect();
    let at = code
        .iter()
        .position(|ins| named.contains(&(ins.ip() as usize)))
        .ok_or("the channel link does not decode")?;
    let text = copied_text(&code[at..]).ok_or("the channel link shows no text")?;
    let writes = |ins: &Instruction, register: Register| {
        ins.op0_kind() == OpKind::Register
            && ins.op0_register().full_register() == register
            && !matches!(ins.mnemonic(), Mnemonic::Cmp | Mnemonic::Test | Mnemonic::Push)
    };
    if code[kept + 1..at].iter().any(|ins| writes(ins, model)) {
        return Err("the voice panel loses its model before the channel link".to_owned());
    }
    let channel = code[..at]
        .iter()
        .rev()
        .find(|ins| writes(ins, text))
        .filter(|ins| ins.mnemonic() == Mnemonic::Lea && ins.memory_base() == model)
        .filter(|ins| ins.memory_index() == Register::None)
        .map(|ins| ins.memory_displacement64())
        .filter(|offset| offset % 8 == 0 && (1..LARGEST_MODEL).contains(offset))
        .ok_or("the text of the channel link is not in the model")?;
    arguments::forwards(image, panel, 3).map_err(|refusal| refusal.describe("voice panel"))?;
    Ok(Found {
        panel,
        channel: channel as usize,
    })
}

/// The words of the channel line with the prefix in front, for the `SharedString` at `channel`.
///
/// # Safety
///
/// `channel` is a live `SharedString`.
unsafe fn prefixed(channel: *const [usize; 3], prefix: &str) -> Option<[usize; 3]> {
    // SAFETY: the caller's promise.
    let shown = unsafe { SharedString::bytes_at(channel.cast(), MOST_TEXT) }.ok()?;
    let shown = std::str::from_utf8(shown).ok().filter(|text| !text.is_empty())?;
    let text = SharedString::try_owned(&format!("{prefix} \u{b7} {shown}"))?;
    // SAFETY: a `SharedString` is three words, and nothing drops this one.
    Some(unsafe {
        std::mem::transmute::<std::mem::ManuallyDrop<SharedString>, [usize; 3]>(std::mem::ManuallyDrop::new(text))
    })
}

extern "C-unwind" fn detour(model: usize, elements: usize, cx: usize) -> usize {
    // SAFETY: set before the entry is patched, and the locator checked that the panel reads three arguments.
    let original: extern "C-unwind" fn(usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let prefix = PREFIX.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let (Some(prefix), Some(found)) = (prefix, FOUND.get()) else {
        return original(model, elements, cx);
    };
    let channel = (model + found.channel) as *mut [usize; 3];
    // SAFETY: the panel copies the text at this offset out of the model it only borrows, on this thread, so it can be
    // another one until the panel is built. What the panel copied keeps its own count.
    unsafe {
        let Some(words) = prefixed(channel, &prefix) else {
            return original(model, elements, cx);
        };
        let theirs = channel.replace(words);
        let panel = original(model, elements, cx);
        channel.write(theirs);
        SharedString::release_copy(words);
        panel
    }
}

fn set(args: &Value) -> Result<Value, String> {
    let prefix = match &args[0] {
        Value::Null => None,
        Value::String(text) if text.len() <= MOST_TEXT && !text.trim().is_empty() => Some(text.clone()),
        _ => return Err("setVoicePanelPrefix expects a short text or null".to_owned()),
    };
    let mut current = PREFIX.lock().unwrap_or_else(PoisonError::into_inner);
    if *current != prefix {
        *current = prefix;
        drop(current);
        crate::plugin_api::message_decorations::request_redraw();
    }
    Ok(Value::Bool(true))
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("voice panel: {error}"),
    };
    let _ = FOUND.set(found);
    // SAFETY: the target takes three arguments, and the detour forwards all of them.
    match unsafe { Hook::install(found.panel, detour as *const () as usize, &ORIGINAL) } {
        Ok(hook) => {
            std::mem::forget(hook);
            crate::plugins::natives::register("setVoicePanelPrefix", set);
            format!("voice panel: hooked at {:#x}", found.panel - image.base)
        }
        Err(error) => format!("voice panel: hook failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_channel_line_gets_the_prefix_and_keeps_its_words() {
        let mut words = [0usize; 3];
        let channel = words.as_mut_ptr().cast::<SharedString>();
        // SAFETY: three words hold a `SharedString`, and both are read while they live.
        unsafe {
            channel.write(SharedString::new("General"));
            let shown = prefixed(&words, "0:42").unwrap();
            assert_eq!(
                SharedString::bytes_at(shown.as_ptr().cast(), 64).unwrap(),
                "0:42 \u{b7} General".as_bytes()
            );
            assert_eq!(SharedString::bytes_at(words.as_ptr().cast(), 64).unwrap(), b"General");
            channel.write(SharedString::new(""));
            assert_eq!(prefixed(&words, "0:42"), None);
        }
    }

    #[test]
    fn locates_the_voice_panel() {
        use crate::utils::pins::{Address, Offset, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let found = locate(&image);
            println!("{variable}: {found:x?}");
            assert!(variable != "EQUICORD_TEST_PE" || found.is_ok(), "{found:?}");
            let mut pins = Pins::open(&image, "voice_panel");
            pins.pin(
                "panel",
                found.as_ref().ok().map(|found| Address(found.panel - image.base)),
            );
            pins.pin("channel_offset", found.as_ref().ok().map(|found| Offset(found.channel)));
        }
    }
}
