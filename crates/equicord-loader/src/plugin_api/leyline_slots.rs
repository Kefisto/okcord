//! Plugin nodes in two places Phoenix builds as leyline elements: the rows of Discord's Devices page, and the theme
//! tile of the profile editor. Each has one builder that returns the finished element, the nodes go behind it.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::extensions;
use super::message_decorations::{append_extension, hosts_views};
use crate::components::gpui;
use crate::patches::advanced_permissions::column_around;
use crate::patches::locate::functions_referencing;
use crate::utils::arguments::forwards;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Operand};
use crate::utils::sys::is_plausible_ptr;

const DEVICES: &str = "device_row";
const EDITOR: &str = "profile_editor";
const DEVICE_ARGUMENTS: usize = 4;
const TILE_ARGUMENTS: usize = 2;
const LONGEST_HASH: usize = 256;
const TILE_GAP: f32 = 4.0;

static DEVICE_ROW: AtomicUsize = AtomicUsize::new(0);
static SESSION_HASH: AtomicUsize = AtomicUsize::new(0);
static THEME_TILE: AtomicUsize = AtomicUsize::new(0);

type DeviceRow = extern "C-unwind" fn(usize, usize, usize, usize) -> usize;
type ThemeTile = extern "C-unwind" fn(usize, usize) -> usize;

fn only(image: &Image, first: &[u8], second: &[u8], name: &str) -> Result<usize, String> {
    let found: Vec<usize> = functions_referencing(image, first)
        .intersection(&functions_referencing(image, second))
        .copied()
        .collect();
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("{name} not unique ({} matches)", found.len())),
    }
}

// The row clones four strings of the session it borrows. Three are optional and compared with the empty marker first,
// the one that is not is the id the log out button sends.
fn locate_device_row(image: &Image) -> Result<(usize, usize), String> {
    let row = only(image, b"AUTH_SESSIONS_OS_UNKNOWN", b"device-logout", "device row")?;
    forwards(image, row, DEVICE_ARGUMENTS).map_err(|refusal| refusal.describe("device row"))?;
    let (start, end) = image.function_bounds(row).ok_or("the device row has no bounds")?;
    let (mut lent, mut optional) = (BTreeSet::new(), BTreeSet::new());
    let session = |value| match value {
        Value::Offset {
            from: Holder::Argument(1),
            offset,
        } if offset > 0 => Some(offset as usize),
        _ => None,
    };
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(_) => lent.extend((0..DEVICE_ARGUMENTS).filter_map(|at| session(state.argument(at)))),
            Op::Compare {
                lhs: Operand::Mem(mem),
                rhs: Operand::Imm(-1),
            } => optional.extend(session(state.address(mem, 0))),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let required: Vec<usize> = lent.difference(&optional).copied().collect();
    match required[..] {
        [hash] if optional.len() == 3 => Ok((row, hash)),
        _ => Err(format!("session id unclear, {lent:x?} lent and {optional:x?} optional")),
    }
}

fn locate_theme_tile(image: &Image) -> Result<usize, String> {
    let tile = only(image, b"wys-tile-banner-color", b"wys-tile-theme-reset", "theme tile")?;
    forwards(image, tile, TILE_ARGUMENTS).map_err(|refusal| refusal.describe("theme tile"))?;
    Ok(tile)
}

/// # Safety
///
/// `session` is the session a device row was just built from.
unsafe fn session_hash(session: usize) -> Option<String> {
    if !is_plausible_ptr(session) {
        return None;
    }
    // SAFETY: the caller's promise, and the locator read the offset of this String off the row.
    unsafe {
        let [_, text, len] = ((session + SESSION_HASH.load(Ordering::Relaxed)) as *const [usize; 3]).read_unaligned();
        if !is_plausible_ptr(text) || !(1..=LONGEST_HASH).contains(&len) {
            return None;
        }
        let text = std::slice::from_raw_parts(text as *const u8, len);
        std::str::from_utf8(text).ok().map(str::to_owned)
    }
}

fn can_draw(slot: &str) -> bool {
    extensions::has_visible_slot(slot) && gpui::is_ready() && hosts_views()
}

extern "C-unwind" fn device_row(view: usize, session: usize, current: usize, cx: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: DeviceRow = unsafe { std::mem::transmute(DEVICE_ROW.load(Ordering::Acquire)) };
    let row = original(view, session, current, cx);
    if !can_draw(DEVICES) {
        return row;
    }
    // SAFETY: Phoenix lends the session for the whole call.
    let Some(hash) = (unsafe { session_hash(session) }) else {
        return row;
    };
    let [entries] = extensions::visible_matching([DEVICES], |entry| entry.target == hash);
    entries
        .into_iter()
        .fold(row, |row, entry| append_extension(row, DEVICES, entry))
}

extern "C-unwind" fn theme_tile(state: usize, cx: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: ThemeTile = unsafe { std::mem::transmute(THEME_TILE.load(Ordering::Acquire)) };
    let tile = original(state, cx);
    if !can_draw(EDITOR) {
        return tile;
    }
    // The tile is a square that cuts off what does not fit, so the nodes go into a column with it.
    let Some(column) = column_around(tile, TILE_GAP) else {
        return tile;
    };
    extensions::visible_for_slot(EDITOR)
        .into_iter()
        .fold(column, |column, entry| append_extension(column, EDITOR, entry))
}

fn hook(image: &Image, target: usize, detour: usize, original: &'static AtomicUsize) -> String {
    // SAFETY: the target is the one builder with these strings, and the detour takes and forwards every argument it
    // reads.
    match unsafe { Hook::install(target, detour, original) } {
        Ok(hook) => {
            std::mem::forget(hook);
            format!("hooked at {:#x}", target - image.base)
        }
        Err(error) => format!("off ({error})"),
    }
}

pub fn install(image: &Image) -> String {
    let devices = match locate_device_row(image) {
        Ok((row, hash)) => {
            SESSION_HASH.store(hash, Ordering::Relaxed);
            hook(image, row, device_row as *const () as usize, &DEVICE_ROW)
        }
        Err(error) => format!("off ({error})"),
    };
    let editor = match locate_theme_tile(image) {
        Ok(tile) => hook(image, tile, theme_tile as *const () as usize, &THEME_TILE),
        Err(error) => format!("off ({error})"),
    };
    format!("leyline_slots: device rows {devices}, profile editor {editor}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_device_row_and_the_theme_tile() {
        use crate::utils::pins::{Address, Offset, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (row, hash) = locate_device_row(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let tile = locate_theme_tile(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "leyline_slots");
            pins.pin("device_row", Address(row - image.base));
            pins.pin("session_hash_offset", Offset(hash));
            pins.pin("theme_tile", Address(tile - image.base));
        }
    }

    #[test]
    fn a_session_without_a_readable_id_gives_none() {
        // SAFETY: nothing is read behind an address that cannot be one.
        assert_eq!(unsafe { session_hash(0) }, None);
        let text = "aGFzaA==".to_owned();
        let session = [[0usize; 3], [text.capacity(), text.as_ptr() as usize, text.len()]];
        SESSION_HASH.store(size_of::<[usize; 3]>(), Ordering::Relaxed);
        // SAFETY: the session is laid out as the row reads it.
        assert_eq!(
            unsafe { session_hash(session.as_ptr() as usize) },
            Some("aGFzaA==".to_owned())
        );
    }
}
