//! The avatar in front of a user's mention and the icon behind a role's. Phoenix draws a custom emoji in a message as an
//! inline item that names the emoji by its id, and asks one function for the address of its picture. The avatar is such
//! an item under the user's id, and that function answers with the avatar for it. No emoji has the id of a user or a
//! role.
//!
//! Adapted from PhoeCord (GPL-3.0-or-later).

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap};
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::Value;

use super::mentions::{self, Style};
use crate::components::gpui::allocate;
use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Operand, Reg};

const INLINE_ARGUMENTS: usize = 3;
const ADDRESS_ARGUMENTS: usize = 7;
/// rax, what an x86-64 function returns in.
const RESULT: Reg = Reg(0);
const MOST_USERS: usize = 4096;
/// In place of the capacity of a string, for an item that is a custom emoji.
const EMOJI: u64 = u64::MAX;

static INLINE: AtomicUsize = AtomicUsize::new(0);
static ADDRESS: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static WITHOUT_AT_SIGN: AtomicBool = AtomicBool::new(false);
/// The address of a picture by the id its item has.
static AVATARS: Mutex<Option<HashMap<u64, String>>> = Mutex::new(None);
/// The icon of a role, None for one without.
static ICONS: Mutex<Option<HashMap<u64, Option<String>>>> = Mutex::new(None);

/// A `String` of Phoenix's.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Text {
    capacity: usize,
    pointer: *const u8,
    len: usize,
}

/// Phoenix's inline item for a custom emoji. Only the first bytes of the last two words are set.
#[repr(C)]
#[derive(Debug)]
struct Item {
    kind: u64,
    name: Text,
    id: u64,
    animated: u64,
    rest: [u64; 3],
}

const _: () = assert!(size_of::<Item>() == 0x48);

type Inline = extern "C-unwind" fn(usize, *mut Item, *const Style) -> usize;
type Address = extern "C-unwind" fn(*mut Text, usize, usize, usize, u64, usize, usize) -> *mut Text;

fn avatar(user: u64) -> String {
    let known = crate::api::state::query("user", &user.to_string(), "");
    match known["avatar"].as_str() {
        Some(hash) => format!("https://cdn.discordapp.com/avatars/{user}/{hash}.webp?size=48"),
        None => format!("https://cdn.discordapp.com/embed/avatars/{}.png", (user >> 22) % 6),
    }
}

fn role_icon(guild: &Value, role: u64) -> Option<String> {
    let id = role.to_string();
    let mut roles = guild["roles"].as_array()?.iter();
    let icon = roles.find(|role| role["id"] == id.as_str())?["icon"].as_str()?;
    Some(format!(
        "https://cdn.discordapp.com/role-icons/{id}/{icon}.webp?size=48"
    ))
}

/// The id a member's item has. Who has an avatar of its own on this server gets one that differs from server to server.
fn item_of(guild: u64, user: u64, avatar: Option<&str>) -> (u64, Option<String>) {
    let Some(hash) = avatar else {
        return (user, None);
    };
    let address = format!("https://cdn.discordapp.com/guilds/{guild}/users/{user}/avatars/{hash}.webp?size=48");
    (user ^ guild.rotate_left(21), Some(address))
}

fn keep(id: u64, address: Option<String>, otherwise: impl FnOnce() -> String) {
    let mut avatars = AVATARS.lock().unwrap_or_else(|error| error.into_inner());
    let avatars = avatars.get_or_insert_default();
    if avatars.len() >= MOST_USERS {
        avatars.clear();
    }
    match address {
        Some(address) => _ = avatars.insert(id, address),
        None => _ = avatars.entry(id).or_insert_with(otherwise),
    }
}

/// Puts the avatar of a mentioned user into the text that is being built.
///
/// # Safety
///
/// `builder` and `style` are what Phoenix passes with a mention's run.
pub(super) unsafe fn before_mention(builder: usize, guild: u64, user: u64, style: *const Style) {
    if !ENABLED.load(Ordering::Relaxed) || user == 0 {
        return;
    }
    let (id, own) = item_of(guild, user, super::roles::member_avatar(guild, user).as_deref());
    keep(id, own, || avatar(user));
    // SAFETY: the caller's promise.
    unsafe { push_picture(builder, id, style) };
}

/// Puts the icon of a mentioned role behind its name.
///
/// # Safety
///
/// `builder` and `style` are what Phoenix passes with a mention's run.
pub(super) unsafe fn after_role(builder: usize, guild: u64, role: u64, style: *const Style) {
    if !ENABLED.load(Ordering::Relaxed) || guild == 0 || role == 0 {
        return;
    }
    let icon = {
        let mut icons = ICONS.lock().unwrap_or_else(|error| error.into_inner());
        let icons = icons.get_or_insert_default();
        if icons.len() >= MOST_USERS {
            icons.clear();
        }
        if let Entry::Vacant(icon) = icons.entry(role) {
            let guild = crate::api::state::query("guild", &guild.to_string(), "");
            if guild["roles"].is_array() {
                icon.insert(role_icon(&guild, role));
            }
        }
        icons.get(&role).cloned().flatten()
    };
    if let Some(icon) = icon {
        keep(role, Some(icon), String::new);
        // SAFETY: the caller's promise.
        unsafe { push_picture(builder, role, style) };
    }
}

/// # Safety
///
/// `builder` and `style` are what Phoenix passes with a mention's run.
unsafe fn push_picture(builder: usize, id: u64, style: *const Style) {
    let inline = INLINE.load(Ordering::Acquire);
    if inline == 0 {
        return;
    }
    let mut item = Item {
        kind: EMOJI,
        name: Text {
            capacity: 0,
            pointer: std::ptr::dangling(),
            len: 0,
        },
        id,
        animated: 1,
        rest: [0; 3],
    };
    // SAFETY: the locator matched the item the markup walk builds for a custom emoji and hands the same function with
    // the same builder. The function moves the item out, and an empty string owns no memory.
    unsafe {
        let inline: Inline = std::mem::transmute(inline);
        inline(builder, &mut item, style);
    }
}

/// A mention's text the way the plugin wants it.
pub(super) fn text(shown: &str) -> &str {
    if ENABLED.load(Ordering::Relaxed) && WITHOUT_AT_SIGN.load(Ordering::Relaxed) {
        shown.strip_prefix('@').unwrap_or(shown)
    } else {
        shown
    }
}

fn avatar_text(id: u64) -> Option<Text> {
    let avatars = AVATARS.lock().unwrap_or_else(|error| error.into_inner());
    let avatar = avatars.as_ref()?.get(&id)?;
    let pointer = allocate(1, avatar.len());
    if pointer.is_null() {
        return None;
    }
    // SAFETY: the allocation is as long as the address.
    unsafe { pointer.copy_from_nonoverlapping(avatar.as_ptr(), avatar.len()) };
    Some(Text {
        capacity: avatar.len(),
        pointer,
        len: avatar.len(),
    })
}

extern "C-unwind" fn address(
    out: *mut Text,
    media: usize,
    host: usize,
    len: usize,
    id: u64,
    animated: usize,
    options: usize,
) -> *mut Text {
    let own = ENABLED
        .load(Ordering::Relaxed)
        .then(|| std::panic::catch_unwind(|| avatar_text(id)).unwrap_or_default())
        .flatten();
    if let Some(own) = own {
        // SAFETY: the locator saw the function write a string of three words there, from Phoenix's allocator.
        unsafe { out.write(own) };
        return out;
    }
    // SAFETY: set before the entry is patched.
    let original: Address = unsafe { std::mem::transmute(ADDRESS.load(Ordering::Acquire)) };
    original(out, media, host, len, id, animated, options)
}

/// The function the markup walk hands an inline item, the one that adds an object replacement character.
fn locate_inline(image: &Image, walk: usize) -> Result<usize, String> {
    const OBJECT: i64 = 0x00bc_bfef;
    let mut callees = image.callees(walk, Callees::CALLS);
    callees.sort_unstable();
    callees.dedup();
    callees.retain(|&callee| {
        image.function_bounds(callee).is_some_and(|(start, end)| {
            start == callee
                && crate::utils::ops::code(image, start, end).iter().any(
                    |insn| matches!(insn.op, Op::Store { src: Operand::Imm(value), size: 4, .. } if value == OBJECT),
                )
        })
    });
    let [inline] = callees[..] else {
        return Err(format!("inline item push not unique ({} matches)", callees.len()));
    };
    builds_emoji(image, walk)?;
    Ok(inline)
}

/// The markup walk writes an item with the tag of a custom emoji, then its id and whether it is animated.
fn builds_emoji(image: &Image, walk: usize) -> Result<(), String> {
    const ID: i64 = std::mem::offset_of!(Item, id) as i64;
    const ANIMATED: i64 = std::mem::offset_of!(Item, animated) as i64;
    let (start, end) = image.function_bounds(walk).ok_or("markup walk has no bounds")?;
    let (mut tags, mut ids, mut animated) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Store { src, mem, size, .. } = insn.op
            && let flow::Value::Stack(at) = state.address(mem, 0)
        {
            match size {
                8 if state.operand(src) == flow::Value::Constant(EMOJI) => _ = tags.insert(at),
                8 => _ = ids.insert(at - ID),
                1 => _ = animated.insert(at - ANIMATED),
                _ => {}
            }
        }
        ControlFlow::Continue(())
    });
    if tags.iter().any(|at| ids.contains(at) && animated.contains(at)) {
        Ok(())
    } else {
        Err("the markup walk builds no custom emoji item".to_owned())
    }
}

/// Whether `function` writes a string to its first argument and returns that.
fn writes_text(image: &Image, function: usize) -> bool {
    let Some((start, end)) = image.function_bounds(function) else {
        return false;
    };
    let (mut length, mut returned) = (false, false);
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Store { mem, size: 8, .. } => {
                length |= state.address(mem, 0)
                    == flow::Value::Offset {
                        from: flow::Holder::Argument(0),
                        offset: 16,
                    };
            }
            Op::Return => returned |= state.value(RESULT) == flow::Value::Argument(0),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    length && returned
}

/// The function that writes the address of a custom emoji's picture. Others by that name take less.
fn locate_address(image: &Image) -> Result<usize, String> {
    let mut found: Vec<usize> = functions_referencing(image, b"getEmojiURL").into_iter().collect();
    found.retain(|&function| {
        arguments::forwards(image, function, ADDRESS_ARGUMENTS).is_ok() && writes_text(image, function)
    });
    match found[..] {
        [address] => Ok(address),
        _ => Err(format!("emoji address not unique ({} matches)", found.len())),
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let inline = locate_inline(image, mentions::markup_walk(image)?)?;
    arguments::forwards(image, inline, INLINE_ARGUMENTS).map_err(|refusal| refusal.describe("inline item push"))?;
    let target = locate_address(image)?;
    // SAFETY: the address goes to the first argument, which the function returns, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, address as *const () as usize, &ADDRESS) }?;
    std::mem::forget(hook);
    INLINE.store(inline, Ordering::Release);
    natives::register("setMentionAvatars", |args| {
        ENABLED.store(args[0].is_object(), Ordering::Relaxed);
        WITHOUT_AT_SIGN.store(args[0]["showAtSymbol"] == false, Ordering::Relaxed);
        if args[0].is_object() {
            super::roles::watch();
        }
        *AVATARS.lock().unwrap_or_else(|error| error.into_inner()) = None;
        *ICONS.lock().unwrap_or_else(|error| error.into_inner()) = None;
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    Ok(format!("at {:#x} and {:#x}", inline - image.base, target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn a_picture_is_the_one_of_the_server_where_it_has_one() {
        let guild = serde_json::json!({ "roles": [{ "id": "7", "icon": "ab" }, { "id": "8", "icon": null }] });
        let icon = role_icon(&guild, 7).unwrap();
        assert_eq!(icon, "https://cdn.discordapp.com/role-icons/7/ab.webp?size=48");
        assert!(role_icon(&guild, 8).is_none() && role_icon(&guild, 9).is_none());
        assert_eq!(item_of(5, 6, None), (6, None));
        let (one, address) = item_of(5, 6, Some("cd"));
        assert!(address.unwrap().contains("/guilds/5/users/6/avatars/cd.webp"));
        assert_ne!(one, item_of(9, 6, Some("cd")).0);
    }

    #[test]
    fn locates_the_inline_item_push_and_the_emoji_address() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let walk = mentions::markup_walk(&image).expect(variable);
            let inline = locate_inline(&image, walk).expect(variable);
            let address = locate_address(&image).expect(variable);
            for (target, count) in [(inline, INLINE_ARGUMENTS), (address, ADDRESS_ARGUMENTS)] {
                arguments::forwards(&image, target, count)
                    .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("mention avatars")));
            }
            let mut pins = Pins::open(&image, "chat_mention_avatars");
            pins.pin("inline", Address(inline - image.base));
            pins.pin("address", Address(address - image.base));
        }
    }
}
