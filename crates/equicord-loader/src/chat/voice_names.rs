//! The color of the names under a voice channel in the channel list. The row's builder sets it on the element around
//! the name, so its calls there get another color while the row of a user with a colored role is built.

use std::cell::Cell;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind};

use super::{names, roles};
use crate::components::theme_engine::hsl_to_rgba_u32;
use crate::patches::locate::{functions_referencing, x86_code};
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::{Hook, replace_direct_call};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

const ARGUMENTS: usize = 5;
const COLOR_ARGUMENTS: usize = 2;

static ROW: AtomicUsize = AtomicUsize::new(0);
static SET_COLOR: AtomicUsize = AtomicUsize::new(0);
static USER: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static BUILDING: Cell<Option<u32>> = const { Cell::new(None) };
}

#[derive(Debug, PartialEq)]
struct Targets {
    row: usize,
    user: usize,
    set_color: usize,
    sites: Vec<usize>,
}

/// The builder of a voice user's row, its user's id in the state it borrows and its calls that color the name.
fn locate(image: &Image) -> Result<Targets, String> {
    let rows: Vec<usize> = functions_referencing(image, b"vu-avatar-box")
        .intersection(&functions_referencing(image, b"voice-user-name"))
        .copied()
        .collect();
    let [row] = rows[..] else {
        return Err(format!("voice user row not unique ({} matches)", rows.len()));
    };
    let (start, end) = image.function_bounds(row).ok_or("voice user row has no bounds")?;
    let loads = |text: &[u8]| -> Vec<usize> {
        flow::addresses(image, start, end)
            .into_iter()
            .filter(|&(_, target)| image.read(target, text.len()) == Some(text))
            .map(|(site, _)| site)
            .collect()
    };
    let boxes = loads(b"vu-name");
    let names = loads(b"voice-user-name");
    if boxes.is_empty() {
        return Err("the voice user row has no name".to_owned());
    }
    // The color comes out of the theme, so the call that sets it is the one whose second argument was just loaded.
    let mut colored: Vec<(usize, usize)> = Vec::new();
    for &from in &boxes {
        let to = names
            .iter()
            .copied()
            .find(|&name| name > from)
            .ok_or("a name of the voice user row has no text")?;
        let code = x86_code(image, from, to);
        let mut last = None;
        for (site, callee) in image.branches(from, to, Callees::CALLS) {
            let at = code.partition_point(|ins| (ins.ip() as usize) < site);
            let loaded = code[..at]
                .iter()
                .rev()
                .take_while(|ins| ins.mnemonic() != Mnemonic::Call)
                .take(6)
                .any(|ins| {
                    ins.mnemonic() == Mnemonic::Mov
                        && ins.op0_register() == second_argument(image)
                        && ins.op1_kind() == OpKind::Memory
                        && !ins.is_ip_rel_memory_operand()
                });
            if loaded {
                last = Some((site, callee));
            }
        }
        colored.push(last.ok_or("a name of the voice user row gets no color")?);
    }
    let set_color = colored[0].1;
    if colored.iter().any(|&(_, callee)| callee != set_color) {
        return Err("the names of the voice user row are colored in different ways".to_owned());
    }
    Ok(Targets {
        row,
        user: user_offset(image, start, end)?,
        set_color,
        sites: colored.into_iter().map(|(site, _)| site).collect(),
    })
}

fn second_argument(image: &Image) -> iced_x86::Register {
    match arguments::abi(image) {
        Ok(arguments::Abi::SysV) => iced_x86::Register::ESI,
        _ => iced_x86::Register::EDX,
    }
}

/// The row gives its elements ids made of a text and the user's id, which it reads from its state first.
fn user_offset(image: &Image, start: usize, end: usize) -> Result<usize, String> {
    const TEXT: usize = 1;
    const KEY: usize = 3;
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(_) = insn.op
            && matches!(state.argument(TEXT), flow::Value::Address(_))
            && matches!(state.argument(TEXT + 1), flow::Value::Constant(_))
            && let flow::Value::Loaded {
                from: Holder::Argument(0),
                offset: offset @ 1..,
                size: 8,
            } = state.argument(KEY)
        {
            found.push(offset);
        }
        ControlFlow::Continue(())
    });
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [offset] => Ok(offset as usize),
        _ => Err(format!("user of the voice user row unclear ({found:x?})")),
    }
}

/// # Safety
///
/// `state` is what Phoenix lends the row's builder.
unsafe fn color_of(state: *const u8) -> Option<u32> {
    if state.is_null() || !names::colors_voice_users() {
        return None;
    }
    // SAFETY: the locator saw the builder take the user's id from here.
    let user = unsafe { state.add(USER.load(Ordering::Relaxed)).cast::<u64>().read_unaligned() };
    let guild = crate::plugin_api::extensions::live_context().guild_id;
    if guild == 0 || !crate::plugin_api::extensions::is_snowflake(user) {
        return None;
    }
    roles::look_up(guild, user);
    let [h, s, l, _] = names::plain_color(guild, user)?;
    Some(hsl_to_rgba_u32(h * 360.0, s, l, u8::MAX))
}

type Row = extern "C-unwind" fn(*const u8, usize, f32, usize, usize) -> usize;

extern "C-unwind" fn row(state: *const u8, theme: usize, scale: f32, a: usize, b: usize) -> usize {
    // SAFETY: Phoenix lends the state for the call.
    let color = std::panic::catch_unwind(|| unsafe { color_of(state) }).unwrap_or_default();
    // SAFETY: set before the entry is patched.
    let original: Row = unsafe { std::mem::transmute(ROW.load(Ordering::Acquire)) };
    BUILDING.set(color);
    let built = original(state, theme, scale, a, b);
    BUILDING.set(None);
    built
}

extern "C-unwind" fn set_color(element: usize, color: u32) -> usize {
    // SAFETY: set before the first call site is patched.
    let original: extern "C-unwind" fn(usize, u32) -> usize =
        unsafe { std::mem::transmute(SET_COLOR.load(Ordering::Acquire)) };
    original(element, BUILDING.get().unwrap_or(color))
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let targets = locate(image)?;
    arguments::forwards(image, targets.row, ARGUMENTS).map_err(|refusal| refusal.describe("voice user row"))?;
    arguments::forwards(image, targets.set_color, COLOR_ARGUMENTS)
        .map_err(|refusal| refusal.describe("name color setter"))?;
    USER.store(targets.user, Ordering::Relaxed);
    SET_COLOR.store(targets.set_color, Ordering::Release);
    for &site in &targets.sites {
        replace_direct_call(image, site, targets.set_color, set_color as *const () as usize, || {
            Ok(())
        })?;
    }
    // SAFETY: the builder returns its element in a register, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(targets.row, row as *const () as usize, &ROW) }?;
    std::mem::forget(hook);
    Ok(format!(
        "at {:#x}, user at {:#x}",
        targets.row - image.base,
        targets.user
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_voice_user_row() {
        for variable in ["EQUICORD_TEST_PE"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let targets = locate(&image).expect(variable);
            arguments::forwards(&image, targets.row, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("voice user row")));
            arguments::forwards(&image, targets.set_color, COLOR_ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("name color setter")));
            assert_eq!(targets.sites.len(), 2, "{variable}");
            let mut pins = Pins::open(&image, "chat_voice_names");
            pins.pin("row", Address(targets.row - image.base));
            pins.pin("user_offset", Offset(targets.user));
            pins.pin("set_color", Address(targets.set_color - image.base));
        }
    }
}
