//! The color of a user mention in a message. Phoenix turns a message's markup into styled runs and draws a role's
//! mention in its color. A user's mention gets the plain style, so it is handed over with a role's.
//!
//! The run a mention becomes was found by PhoeCord (GPL-3.0-or-later).

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::{labels, mention_avatars, names, roles, row};
use crate::components::theme_engine::hsl_to_rgba_u32;
use crate::patches::locate::functions_referencing;
use crate::utils::arguments;
use crate::utils::flow;
use crate::utils::flow::Value;
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Operand, Reg};

const ARGUMENTS: usize = 5;
/// The kind of link a user's mention carries, in front of the user's id.
const USER: u64 = 6;
/// The same for a role, or for no one's id where everyone is mentioned.
const ROLE: u64 = 7;
const STYLE: usize = 0x60;
const COLORED: u32 = 0;
const PLAIN: u32 = 2;
/// From the tag of a style's mention to the color of a colored one.
const TAG_TO_COLOR: usize = 0x14;

static PUSH: AtomicUsize = AtomicUsize::new(0);
static TAG: AtomicUsize = AtomicUsize::new(0);
static ROLES: AtomicBool = AtomicBool::new(false);

type Push = extern "C-unwind" fn(usize, usize, usize, *const Style, *const [u64; 2]) -> usize;

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub(super) struct Style([u8; STYLE]);

impl Style {
    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(std::array::from_fn(|byte| self.0[at + byte]))
    }

    /// This style of a plain mention as one in `rgb`.
    fn colored(mut self, tag: usize, rgb: u32) -> Option<Style> {
        if self.word(tag) != PLAIN {
            return None;
        }
        self.0[tag..tag + 4].copy_from_slice(&COLORED.to_le_bytes());
        self.0[tag + TAG_TO_COLOR..][..4].copy_from_slice(&rgb.to_le_bytes());
        Some(self)
    }
}

/// The server a user is mentioned in and the user.
///
/// # Safety
///
/// `link` is what Phoenix passes with a run.
unsafe fn mentioned(link: *const [u64; 2]) -> Option<(u64, u64)> {
    // SAFETY: the caller's promise.
    unsafe { linked(link, USER) }
}

/// The server and what is mentioned there, for a mention of this kind.
///
/// # Safety
///
/// `link` is what Phoenix passes with a run.
unsafe fn linked(link: *const [u64; 2], wanted: u64) -> Option<(u64, u64)> {
    if link.is_null() {
        return None;
    }
    // SAFETY: the caller's promise. A link of either kind holds an id behind it.
    let [kind, id] = unsafe { link.read_unaligned() };
    let guild = || {
        row::rendering().map_or_else(
            || crate::plugin_api::extensions::live_context().guild_id,
            |row| row.guild,
        )
    };
    (kind == wanted).then(|| (guild(), id))
}

/// The text of a mention with another name in it.
///
/// # Safety
///
/// `text` and `len` are a run's text, and `link` its link.
unsafe fn renamed(text: usize, len: usize, link: *const [u64; 2]) -> Option<String> {
    const LONGEST: usize = 256;
    if text == 0 || len > LONGEST {
        return None;
    }
    // SAFETY: the caller's promise.
    let (guild, user) = unsafe { mentioned(link) }?;
    // SAFETY: as above.
    let shown = std::str::from_utf8(unsafe { std::slice::from_raw_parts(text as *const u8, len) }).ok()?;
    let name = shown.strip_prefix('@')?;
    let label = labels::label(labels::MENTIONS, guild, user, name, row::rendering());
    let own = label.map(|label| format!("{}{}", label.mention_prefix(), label.text()));
    Some(mention_avatars::text(own.as_deref().unwrap_or(shown)).to_owned())
}

/// The server and the user of a run that is a mention in a message.
///
/// # Safety
///
/// `text` and `link` are what Phoenix passes with a run.
unsafe fn avatar_of(text: usize, len: usize, link: *const [u64; 2]) -> Option<(u64, u64)> {
    // SAFETY: the caller's promise.
    unsafe {
        let mentioned = mentioned(link)?;
        (text != 0 && len > 1 && (text as *const u8).read() == b'@').then_some(mentioned)
    }
}

/// # Safety
///
/// `style` and `link` are what Phoenix passes with a run.
unsafe fn colored(style: *const Style, link: *const [u64; 2]) -> Option<Style> {
    if !names::shows_mentions() || style.is_null() {
        return None;
    }
    // SAFETY: the caller's promise.
    let (guild, user) = unsafe { mentioned(link) }?;
    let [h, s, l, _] = roles::member_color(guild, user)?;
    // SAFETY: as above.
    unsafe { style.read_unaligned() }.colored(
        TAG.load(Ordering::Relaxed),
        hsl_to_rgba_u32(h * 360.0, s, l, u8::MAX) >> 8,
    )
}

extern "C-unwind" fn push(
    builder: usize,
    text: usize,
    len: usize,
    style: *const Style,
    link: *const [u64; 2],
) -> usize {
    // SAFETY: Phoenix's own arguments.
    let own = std::panic::catch_unwind(|| unsafe { colored(style, link) }).unwrap_or_default();
    // SAFETY: set before the entry is patched.
    let original: Push = unsafe { std::mem::transmute(PUSH.load(Ordering::Acquire)) };
    // SAFETY: Phoenix's own arguments. The avatar goes into the text before the mention's run does.
    let _ = std::panic::catch_unwind(|| unsafe {
        if let Some((guild, user)) = avatar_of(text, len, link) {
            mention_avatars::before_mention(builder, guild, user, style);
        }
    });
    // SAFETY: as above.
    let renamed = std::panic::catch_unwind(|| unsafe { renamed(text, len, link) }).unwrap_or_default();
    // The push copies the text, which its caller frees right after.
    let (text, len) = renamed
        .as_ref()
        .map_or((text, len), |name| (name.as_ptr() as usize, name.len()));
    let pushed = original(builder, text, len, own.as_ref().map_or(style, std::ptr::from_ref), link);
    // SAFETY: Phoenix's own arguments, which it lends for the whole call.
    let _ = std::panic::catch_unwind(|| unsafe {
        if ROLES.load(Ordering::Relaxed)
            && let Some((guild, role)) = linked(link, ROLE)
        {
            mention_avatars::after_role(builder, guild, role, style);
        }
    });
    pushed
}

/// The function that turns a message's markup into text.
pub(super) fn markup_walk(image: &Image) -> Result<usize, String> {
    let walks: Vec<usize> = functions_referencing(image, b"CHANNEL_BROWSER_TITLE")
        .intersection(&functions_referencing(image, b"UNKNOWN_GAME_PLACEHOLDER"))
        .copied()
        .collect();
    match walks[..] {
        [walk] => Ok(walk),
        _ => Err(format!("markup walk not unique ({} matches)", walks.len())),
    }
}

/// The function that adds a linked run, and where its style tells a mention.
fn locate(image: &Image) -> Result<(usize, usize), String> {
    let walk = markup_walk(image)?;
    let (start, end) = image.function_bounds(walk).ok_or("markup walk has no bounds")?;
    let (mut pushes, mut tags) = (BTreeSet::new(), BTreeSet::new());
    // Win64 passes the link on the stack, where it stays for the calls after.
    let mut passed = !matches!(arguments::abi(image), Ok(arguments::Abi::Win64));
    let stays = !passed;
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Store { src, mem, size: 8, .. } = insn.op
            && matches!(state.operand(src), Value::Stack(link) if state.pointee(Value::Stack(link)) == Value::Constant(USER))
            && mem.base == Some(Reg::SP)
        {
            passed = true;
        }
        if let Op::Call(target) = insn.op
            && std::mem::replace(&mut passed, !stays)
            && let Value::Stack(link) = state.argument(4)
            && state.pointee(Value::Stack(link)) == Value::Constant(USER)
            && let Some(callee) = super::called(image, target)
        {
            pushes.insert(callee);
            if let Value::Stack(style) = state.argument(3) {
                tags.extend(
                    (0..STYLE as i64)
                        .step_by(4)
                        .filter(|at| state.pointee(Value::Stack(style + at)) == Value::Constant(PLAIN.into())),
                );
            }
        }
        ControlFlow::Continue(())
    });
    let push = *pushes.first().ok_or("no user mention in the markup walk")?;
    let tag = *tags.first().ok_or("no plain mention in the markup walk")? as usize;
    if pushes.len() != 1 || tags.len() != 1 || tag + TAG_TO_COLOR + 4 > STYLE {
        return Err(format!(
            "user mentions unclear, pushed by {pushes:x?} with tags {tags:x?}"
        ));
    }
    reads_color(image, tag)?;
    Ok((push, tag))
}

/// The walk mentions everyone the way it mentions a role, through the same push.
fn mentions_roles(image: &Image, push: usize) -> Result<(), String> {
    const EVERYONE: &[u8] = b"@everyone";
    let walk = markup_walk(image)?;
    let (start, end) = image.function_bounds(walk).ok_or("markup walk has no bounds")?;
    let (mut kind, mut everyone) = (false, false);
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Store { src, size: 8, .. } if state.operand(src) == Value::Constant(ROLE) => kind = true,
            Op::Call(target) if super::called(image, target) == Some(push) => {
                everyone |= matches!(state.argument(1), Value::Address(text) if image.read(text, EVERYONE.len()) == Some(EVERYONE))
                    && state.argument(2) == Value::Constant(EVERYONE.len() as u64)
                    && kind;
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    everyone
        .then_some(())
        .ok_or_else(|| "the markup walk mentions no roles".to_owned())
}

// The painter of chat text tells a colored mention by its tag and hands the color behind it to the palette.
fn reads_color(image: &Image, tag: usize) -> Result<(), String> {
    use crate::utils::image::Callees;
    const LARGEST: usize = 0x600;
    let painters = image.functions_in_file(b"text.rs");
    let small = |function: usize| {
        image
            .function_bounds(function)
            .filter(|&(start, end)| start == function && end - start <= LARGEST)
    };
    let mut tried: BTreeSet<usize> = BTreeSet::new();
    let mut level: BTreeSet<usize> = painters.iter().map(|&(start, _)| start).collect();
    for _ in 0..2 {
        let callees: BTreeSet<usize> = level
            .iter()
            .flat_map(|&function| image.callees(function, Callees::CALLS))
            .filter(|callee| !tried.contains(callee))
            .collect();
        tried.extend(&callees);
        for (start, end) in callees.iter().filter_map(|&callee| small(callee)) {
            if picks_color(image, start, end, tag) {
                return Ok(());
            }
        }
        level = callees;
    }
    Err("no painter reads a mention's color".to_owned())
}

fn picks_color(image: &Image, start: usize, end: usize, tag: usize) -> bool {
    let mut tagged = false;
    flow::walk(image, start, end, |insn, state| {
        let reads = |at: usize| {
            insn.mem
                .is_some_and(|mem| mem.accessed() == at as i64 && !matches!(state.address(mem, 0), Value::Stack(_)))
        };
        tagged |= matches!(
            insn.op,
            Op::Load { size: 4, .. }
                | Op::Compare {
                    lhs: Operand::Mem(_),
                    ..
                }
        ) && reads(tag);
        if tagged && matches!(insn.op, Op::Load { size: 4, .. }) && reads(tag + TAG_TO_COLOR) {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })
    .is_some()
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let (target, tag) = locate(image)?;
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("mention push"))?;
    TAG.store(tag, Ordering::Relaxed);
    let roles = mentions_roles(image, target);
    ROLES.store(roles.is_ok(), Ordering::Relaxed);
    // SAFETY: the push borrows the style and the link, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, push as *const () as usize, &PUSH) }?;
    std::mem::forget(hook);
    let roles = roles.err().map(|error| format!(", {error}")).unwrap_or_default();
    Ok(format!("at {:#x}{roles}", target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_mention_push() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (target, tag) = locate(&image).expect(variable);
            arguments::forwards(&image, target, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("mention push")));
            mentions_roles(&image, target).expect(variable);
            let mut pins = Pins::open(&image, "chat_mentions");
            pins.pin("push", Address(target - image.base));
            pins.pin("tag_offset", Offset(tag));
        }
    }

    #[test]
    fn only_a_plain_mention_takes_a_color() {
        let mut style = Style([0xff; STYLE]);
        assert!(style.colored(0x28, 0x3498db).is_none());
        style.0[0x28..0x2c].copy_from_slice(&PLAIN.to_le_bytes());
        let colored = style.colored(0x28, 0x3498db).unwrap();
        assert_eq!((colored.word(0x28), colored.word(0x3c)), (COLORED, 0x3498db));
        assert!(
            colored.0[0x2c..0x3c]
                .iter()
                .chain(&colored.0[0x40..])
                .all(|&byte| byte == 0xff)
        );
    }
}
