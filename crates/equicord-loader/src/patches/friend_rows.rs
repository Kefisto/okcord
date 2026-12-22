//! The date of a friend request, on its row of the Friends page. Phoenix builds a row with one function, whose second
//! argument leads to what the row shows. Its user's id names the row's parts.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use serde_json::Value;

use super::locate::{functions_referencing, x86_code};
use crate::components::gpui::{self, Gpui};
use crate::plugins::natives;
use crate::utils::arguments::{self, Abi};
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

const ARGUMENTS: usize = 4;
const MOST_DATES: usize = 5000;
const LONGEST: usize = 40;
/// Left of the two buttons a request has.
const FROM_RIGHT: f32 = 112.0;
const GREY: [f32; 4] = [0.6, 0.06, 0.65, 1.0];

static ROW: AtomicUsize = AtomicUsize::new(0);
static USER: OnceLock<usize> = OnceLock::new();
static DATES: Mutex<Option<HashMap<u64, String>>> = Mutex::new(None);

fn loads(ins: &Instruction, into: Register) -> bool {
    ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == into && ins.op1_kind() == OpKind::Memory
}

/// The row's builder and where what it shows has the user's id.
fn locate(image: &Image) -> Result<(usize, usize), String> {
    const NEAR: usize = 8;
    let rows: Vec<usize> = functions_referencing(image, b"friend-row-item")
        .intersection(&functions_referencing(image, b"friend-row-name"))
        .copied()
        .collect();
    let [row] = rows[..] else {
        return Err(format!("friend row not unique ({} matches)", rows.len()));
    };
    let (start, end) = image.function_bounds(row).ok_or("friend row has no bounds")?;
    let site = flow::addresses(image, start, end)
        .into_iter()
        .find(|&(_, text)| image.read(text, 15) == Some(b"friend-row-item"))
        .map(|(site, _)| site)
        .ok_or("the friend row names no item")?;
    let id = match arguments::abi(image) {
        Ok(Abi::Win64) => Register::R9,
        _ => return Err("the friend row is only known on Windows x64".to_owned()),
    };
    let code = x86_code(image, start, end);
    let at = code.partition_point(|ins| (ins.ip() as usize) < site);
    // The id waits in the frame, where it was put right after it was read.
    let kept = code[at.saturating_sub(NEAR)..at]
        .iter()
        .find(|ins| loads(ins, id) && ins.memory_base() == Register::RBP)
        .map(Instruction::memory_displacement64)
        .ok_or("the friend row's item has no id")?;
    let stored = code
        .iter()
        .position(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == Register::RBP
                && ins.memory_displacement64() == kept
        })
        .ok_or("the friend row's id is never kept")?;
    let read = code[..stored]
        .iter()
        .rev()
        .find(|ins| ins.op0_register() == code[stored].op1_register())
        .filter(|ins| loads(ins, code[stored].op1_register()))
        .ok_or("the friend row's id comes from elsewhere")?;
    let shown = read.memory_base();
    let first = code[..stored]
        .iter()
        .find(|ins| ins.op0_register() == shown && ins.mnemonic() == Mnemonic::Mov);
    let leads = first.is_some_and(|ins| loads(ins, shown) && ins.memory_displacement64() == 0);
    if !leads || read.memory_index() != Register::None {
        return Err("the friend row's id is not in what it shows".to_owned());
    }
    Ok((row, read.memory_displacement64() as usize))
}

/// The date to show on the row of what is at `shown`.
///
/// # Safety
///
/// `shown` is null or what Phoenix lends the builder.
unsafe fn date_of(shown: *const u8) -> Option<String> {
    let dates = DATES.lock().unwrap_or_else(PoisonError::into_inner);
    let dates = dates.as_ref().filter(|_| !shown.is_null())?;
    // SAFETY: the locator followed the id to this place.
    let user = unsafe { shown.add(*USER.get()?).cast::<u64>().read_unaligned() };
    dates.get(&user).cloned()
}

/// # Safety
///
/// `out` holds the row Phoenix built.
unsafe fn add_date(out: *mut [u64; 4], date: &str, app: *mut c_void) {
    if out.is_null() || !gpui::is_ready() {
        return;
    }
    // SAFETY: the caller's promise.
    if unsafe { (*out)[0] } == 0 {
        return;
    }
    gpui::render_with_app(app, || {
        let g = Gpui;
        let row = g.style(g.div(), |style| {
            style.put(style.layout.position, 0u8);
            style.width(1.0);
        });
        // SAFETY: the div takes over the element, and `out` gets the div instead.
        let row = g.push_any(row, unsafe { out.read() });
        let place = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 0.0);
            style.px::<1>(style.layout.inset + 8, FROM_RIGHT);
            style.px::<1>(style.layout.inset + 16, 0.0);
            style.put(style.layout.align_items, 4u8);
        });
        let place = g.child(place, g.text(date, 12.0, 400.0, GREY));
        g.into_any(g.child(row, place), out.cast());
    });
}

type Row = extern "C-unwind" fn(*mut [u64; 4], *const *const u8, usize, *mut c_void) -> *mut [u64; 4];

extern "C-unwind" fn row(out: *mut [u64; 4], item: *const *const u8, window: usize, app: *mut c_void) -> *mut [u64; 4] {
    // The builder uses the item up, so its date is looked up first.
    // SAFETY: Phoenix lends the item to the builder.
    let date = std::panic::catch_unwind(|| unsafe { (!item.is_null()).then(|| date_of(item.read())).flatten() })
        .unwrap_or_default();
    // SAFETY: set before the entry is patched.
    let original: Row = unsafe { std::mem::transmute(ROW.load(Ordering::Acquire)) };
    let built = original(out, item, window, app);
    if let Some(date) = date {
        // SAFETY: Phoenix just built the row into `out`.
        let _ = std::panic::catch_unwind(|| unsafe { add_date(out, &date, app) });
    }
    built
}

pub fn install(image: &Image) -> String {
    let (at, user) = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("friend_rows: off ({error})"),
    };
    if let Err(refusal) = arguments::forwards(image, at, ARGUMENTS) {
        return format!("friend_rows: off ({})", refusal.describe("friend row"));
    }
    let _ = USER.set(user);
    // SAFETY: the builder writes an `AnyElement` to its hidden first argument, and the detour forwards all it takes.
    match unsafe { Hook::install(at, row as *const () as usize, &ROW) } {
        Ok(hook) => std::mem::forget(hook),
        Err(error) => return format!("friend_rows: off ({error})"),
    }
    natives::register("setFriendDates", |args| {
        let dates: HashMap<u64, String> = args[0]
            .as_object()
            .into_iter()
            .flatten()
            .take(MOST_DATES)
            .filter_map(|(id, date)| Some((id.parse().ok()?, date.as_str()?.chars().take(LONGEST).collect())))
            .collect();
        *DATES.lock().unwrap_or_else(PoisonError::into_inner) = (!dates.is_empty()).then_some(dates);
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    format!("friend_rows: hooked at {:#x}, user at {user:#x}", at - image.base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_friend_row() {
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
            return;
        };
        let (at, user) = locate(&image).unwrap();
        arguments::forwards(&image, at, ARGUMENTS).unwrap_or_else(|refusal| panic!("{}", refusal.describe("row")));
        let mut pins = Pins::open(&image, "friend_rows");
        pins.pin("row", Address(at - image.base));
        pins.pin("user_offset", Offset(user));
    }
}
