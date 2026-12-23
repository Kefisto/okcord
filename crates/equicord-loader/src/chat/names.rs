//! The color of a name. A message header and a member row both build the name with one function that borrows an
//! optional color, so the hooks hand it another one.
//!
//! The header's builder was found by PhoeCord (GPL-3.0-or-later).

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iced_x86::{Mnemonic, Register};
use serde_json::{Value, json};

use super::{labels, roles, row};
use crate::components::plugin_modal::hex_to_hsla;
use crate::components::theme_engine::{TextTint, hsl_to_rgba_u32};
use crate::patches::locate::{functions_referencing, x86_code};
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Survivors, choose};
use crate::utils::ops::{Op, Operand, x86_reg};

const HEADER_ARGUMENTS: usize = 10;
/// Which argument of both name builders is the color.
pub(crate) const COLOR: usize = 3;

static HEADER_NAME: AtomicUsize = AtomicUsize::new(0);
/// Whether the header name builder takes over an `Arc<str>`.
static TAKES_NAME: AtomicBool = AtomicBool::new(false);
static RULES: RwLock<Rules> = RwLock::new(Rules {
    irc: None,
    roles: Roles::NONE,
    both_styles: false,
    users: BTreeMap::new(),
});

/// Phoenix's `Option<Hsla>`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct NameColor {
    some: u32,
    hsla: [f32; 4],
}

impl NameColor {
    fn new(hsla: [f32; 4]) -> NameColor {
        NameColor { some: 1, hsla }
    }

    /// # Safety
    ///
    /// `at` is 0 or the address of an `Option<Hsla>` Phoenix lent to a name builder.
    unsafe fn read(at: usize) -> Option<[f32; 4]> {
        if at < 0x10000 || at & 3 != 0 {
            return None;
        }
        // SAFETY: the caller's promise. Only the first byte of the tag is set.
        unsafe { ((at as *const u8).read() != 0).then(|| (at as *const [f32; 4]).byte_add(4).read()) }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Rules {
    irc: Option<Irc>,
    roles: Roles,
    /// Color names although the role color setting shows dots.
    both_styles: bool,
    /// The colors EditUsers gives single users, and whether they replace a role's.
    users: BTreeMap<u64, ([f32; 4], bool)>,
}

/// `{ "<user id>": { "color": "#rrggbb", "overRole": bool } }`, without the entries that are not that.
fn user_colors(colors: &Value) -> BTreeMap<u64, ([f32; 4], bool)> {
    let entry = |(user, style): (&String, &Value)| {
        let color = hex_to_hsla(style["color"].as_str()?)?;
        Some((user.parse().ok()?, (color, style["overRole"] == true)))
    };
    colors.as_object().into_iter().flatten().filter_map(entry).collect()
}

#[derive(Clone, Debug, PartialEq)]
struct Irc {
    lightness: f32,
    saturation: f32,
    seed: String,
    member_list: bool,
    only_uncolored: bool,
    only_dms: bool,
}

/// What RoleColorEverywhere colors besides names in chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Roles {
    pub mentions: bool,
    pub headers: bool,
    /// Names under voice channels.
    pub voice: bool,
    /// How many percent of it the text of a message has.
    pub text: u8,
}

impl Roles {
    const NONE: Roles = Roles {
        mentions: false,
        headers: false,
        voice: false,
        text: 0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Chat,
    MemberList,
}

impl Irc {
    fn parse(options: &Value) -> Option<Irc> {
        let percent =
            |name: &str, default: f64| (options[name].as_f64().unwrap_or(default) / 100.0).clamp(0.0, 1.0) as f32;
        options.is_object().then(|| Irc {
            lightness: percent("lightness", 70.0),
            saturation: percent("saturation", 100.0),
            seed: options["seed"].as_str().unwrap_or_default().to_owned(),
            member_list: options["memberListColors"] == true,
            only_uncolored: options["applyColorOnlyToUsersWithoutColor"] == true,
            only_dms: options["applyColorOnlyInDms"] == true,
        })
    }

    fn color(&self, place: Place, guild: u64, user: u64, native: Option<[f32; 4]>) -> Option<[f32; 4]> {
        if place == Place::MemberList && !self.member_list
            || self.only_dms && guild != 0
            || self.only_uncolored && native.is_some()
        {
            return None;
        }
        let hue = xxh64(format!("{user}{}", self.seed).as_bytes()) % 360;
        Some([hue as f32 / 360.0, self.saturation, self.lightness, 1.0])
    }
}

/// The 64-bit xxHash with seed 0, what IrcColors picks its hue with upstream.
fn xxh64(input: &[u8]) -> u64 {
    const P1: u64 = 0x9e37_79b1_85eb_ca87;
    const P2: u64 = 0xc2b2_ae3d_27d4_eb4f;
    const P3: u64 = 0x1656_67b1_9e37_79f9;
    const P4: u64 = 0x85eb_ca77_c2b2_ae63;
    const P5: u64 = 0x27d4_eb2f_1656_67c5;
    let round = |lane: u64, word: u64| {
        lane.wrapping_add(word.wrapping_mul(P2))
            .rotate_left(31)
            .wrapping_mul(P1)
    };
    let (stripes, rest) = input.as_chunks::<32>();
    let mut hash = P5;
    if !stripes.is_empty() {
        let mut lanes = [P1.wrapping_add(P2), P2, 0, 0u64.wrapping_sub(P1)];
        for stripe in stripes {
            for (lane, word) in lanes.iter_mut().zip(stripe.as_chunks::<8>().0) {
                *lane = round(*lane, u64::from_le_bytes(*word));
            }
        }
        hash = lanes
            .iter()
            .zip([1, 7, 12, 18])
            .fold(0, |sum: u64, (lane, by)| sum.wrapping_add(lane.rotate_left(by)));
        for lane in lanes {
            hash = (hash ^ round(0, lane)).wrapping_mul(P1).wrapping_add(P4);
        }
    }
    hash = hash.wrapping_add(input.len() as u64);
    let (words, rest) = rest.as_chunks::<8>();
    for word in words {
        hash = (hash ^ round(0, u64::from_le_bytes(*word)))
            .rotate_left(27)
            .wrapping_mul(P1)
            .wrapping_add(P4);
    }
    let (halves, rest) = rest.as_chunks::<4>();
    for half in halves {
        hash = (hash ^ u64::from(u32::from_le_bytes(*half)).wrapping_mul(P1))
            .rotate_left(23)
            .wrapping_mul(P2)
            .wrapping_add(P3);
    }
    for &byte in rest {
        hash = (hash ^ u64::from(byte).wrapping_mul(P5))
            .rotate_left(11)
            .wrapping_mul(P1);
    }
    hash = (hash ^ (hash >> 33)).wrapping_mul(P2);
    hash = (hash ^ (hash >> 29)).wrapping_mul(P3);
    hash ^ (hash >> 32)
}

fn rules<R>(read: impl FnOnce(&Rules) -> R) -> R {
    read(&RULES.read().unwrap_or_else(|error| error.into_inner()))
}

/// What a name is drawn in instead of `native`, None to leave it.
fn color(place: Place, guild: u64, user: u64, native: Option<[f32; 4]>) -> Option<[f32; 4]> {
    rules(|rules| {
        if let Some(&(color, over_role)) = rules.users.get(&user)
            && (over_role || native.is_none())
        {
            return Some(color);
        }
        if let Some(color) = rules.irc.as_ref().and_then(|irc| irc.color(place, guild, user, native)) {
            return Some(color);
        }
        (rules.both_styles && native.is_none())
            .then(|| roles::member_color(guild, user))
            .flatten()
    })
}

/// The color a name has outside of a header, such as in the typing line.
pub(super) fn plain_color(guild: u64, user: u64) -> Option<[f32; 4]> {
    let role = roles::member_color(guild, user);
    color(Place::Chat, guild, user, role).or(role)
}

/// The color to mix into the text of the message that is being drawn.
pub(crate) fn text_tint() -> Option<TextTint> {
    let percent = rules(|rules| rules.roles.text);
    let row = (percent != 0).then(row::rendering)??;
    let [h, s, l, _] = plain_color(row.guild, row.author)?;
    let [_, r, g, b] = (hsl_to_rgba_u32(h * 360.0, s, l, u8::MAX) >> 8).to_be_bytes();
    Some(TextTint {
        rgb: [r, g, b],
        percent,
    })
}

pub(super) fn colors_voice_users() -> bool {
    rules(|rules| rules.roles.voice)
}

pub(super) fn shows_mentions() -> bool {
    rules(|rules| rules.roles.mentions)
}

/// The color to hand a name builder in place of the one at `native`.
///
/// # Safety
///
/// `native` is what Phoenix passes the builder as its color.
pub(crate) unsafe fn replacement(place: Place, guild: u64, user: u64, native: usize) -> Option<NameColor> {
    // SAFETY: the caller's promise.
    let native = unsafe { NameColor::read(native) };
    if native.is_some() {
        roles::drawn(guild, user, native);
    }
    color(place, guild, user, native).map(NameColor::new)
}

/// The color for the header of a role group in the member list, whose key is the role's id.
///
/// # Safety
///
/// `key` and `len` are the first two arguments of the header builder.
pub(crate) unsafe fn header_color(key: usize, len: usize) -> Option<[f32; 4]> {
    const LONGEST_ID: usize = 20;
    if !rules(|rules| rules.roles.headers) || key < 0x10000 || !(15..=LONGEST_ID).contains(&len) {
        return None;
    }
    // SAFETY: the locator saw the builder compare its first two arguments as a string.
    let key = unsafe { std::slice::from_raw_parts(key as *const u8, len) };
    let role = std::str::from_utf8(key).ok()?.parse().ok()?;
    roles::role_color(crate::plugin_api::extensions::live_context().guild_id, role)
}

type HeaderName = extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

#[allow(clippy::too_many_arguments)]
extern "C-unwind" fn header_name(
    a: usize,
    name: usize,
    len: usize,
    native: usize,
    e: usize,
    f: usize,
    g: usize,
    h: usize,
    i: usize,
    j: usize,
) -> usize {
    let row = row::rendering();
    let color = std::panic::catch_unwind(|| {
        let row = row?;
        // SAFETY: the locator checked that this argument is the builder's borrowed color.
        unsafe { replacement(Place::Chat, row.guild, row.author, native) }
    })
    .unwrap_or_default();
    let label = std::panic::catch_unwind(|| {
        let row = row.filter(|_| TAKES_NAME.load(Ordering::Relaxed))?;
        // SAFETY: the locator saw the builder take an `Arc<str>` over.
        let shown = unsafe { labels::arc_text(name, len) }?;
        labels::label(labels::CHAT, row.guild, row.author, shown, Some(row))
    })
    .unwrap_or_default();
    let (name, len) = label
        .as_ref()
        // SAFETY: the name is ours to hand on, so ours to give up.
        .and_then(|label| unsafe { labels::arc_instead(name, &label.name) })
        .unwrap_or((name, len));
    let passed = color
        .as_ref()
        .map_or(native, |color| std::ptr::from_ref(color) as usize);
    // SAFETY: as above, and before the builder is done with the color.
    let drawn = unsafe { NameColor::read(passed) };
    // SAFETY: set before the entry is patched.
    let original: HeaderName = unsafe { std::mem::transmute(HEADER_NAME.load(Ordering::Acquire)) };
    let built = original(a, name, len, passed, e, f, g, h, i, j);
    match label {
        // SAFETY: the builder returns an element it owns.
        Some(label) => unsafe { label.behind(built, drawn) },
        None => built,
    }
}

/// Whether `function` reads the text behind the counts of its second argument and gives up one of them.
fn takes_name(image: &Image, function: usize) -> bool {
    const COUNTS: i64 = 16;
    let Some((start, end)) = image.function_bounds(function) else {
        return false;
    };
    let drops: Vec<(usize, Register)> = x86_code(image, start, end)
        .iter()
        .filter(|ins| ins.has_lock_prefix() && matches!(ins.mnemonic(), Mnemonic::Dec | Mnemonic::Sub))
        .filter(|ins| ins.memory_displacement64() == 0)
        .map(|ins| (ins.ip() as usize, ins.memory_base()))
        .collect();
    let (mut text, mut drop) = (false, false);
    flow::walk::<()>(image, start, end, |insn, state| {
        text |= matches!(insn.op, Op::Add { src, imm: COUNTS, .. } if state.value(src) == flow::Value::Argument(1));
        drop |= drops
            .iter()
            .filter(|(at, _)| *at == insn.at)
            .filter_map(|&(_, base)| x86_reg(base))
            .any(|base| state.value(base) == flow::Value::Argument(1));
        ControlFlow::Continue(())
    });
    text && drop
}

/// Whether `function` tests the tag of an optional color at argument `COLOR` and reads the color behind it.
pub(crate) fn borrows_color(image: &Image, function: usize) -> bool {
    let Some((start, end)) = image.function_bounds(function) else {
        return false;
    };
    let (mut tag, mut value) = (false, false);
    let behind = flow::Value::Offset {
        from: Holder::Argument(COLOR as u8),
        offset: 4,
    };
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Compare {
            lhs: Operand::Mem(mem),
            rhs: Operand::Imm(0 | 1),
        } = insn.op
            && state.address(mem, 0) == flow::Value::Argument(COLOR as u8)
        {
            tag = true;
        }
        value |= matches!(insn.op, Op::Add { src, imm: 4, .. } if state.value(src) == flow::Value::Argument(COLOR as u8))
            || insn.mem.is_some_and(|mem| state.address(mem, 0) == behind);
        ControlFlow::Continue(())
    });
    tag && value
}

fn locate_header_name(image: &Image) -> Result<usize, String> {
    let headers = functions_referencing(image, b"message-time-text")
        .intersection(&functions_referencing(image, b"\x0fheader-app-tag-"))
        .copied()
        .collect::<Vec<_>>();
    let [first, others @ ..] = &headers[..] else {
        return Err("no message header loads the app tag".to_owned());
    };
    if others.is_empty() {
        return Err("only one message header loads the app tag".to_owned());
    }
    let mut shared = image.callees(*first, Callees::CALLS);
    shared.sort_unstable();
    shared.dedup();
    shared.retain(|callee| {
        others
            .iter()
            .all(|&header| image.callees(header, Callees::CALLS).contains(callee))
            && image.callers(*callee).iter().all(|&site| {
                image
                    .function_start(site)
                    .is_some_and(|caller| headers.contains(&caller))
            })
    });
    choose(shared, Survivors::One, |callee| {
        borrows_color(image, callee)
            .then_some(callee)
            .ok_or_else(|| "it borrows no color".to_owned())
    })
    .named("header name builder")
}

fn redraw() {
    crate::plugin_api::message_decorations::request_redraw();
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let target = locate_header_name(image)?;
    arguments::forwards(image, target, HEADER_ARGUMENTS).map_err(|refusal| refusal.describe("header name builder"))?;
    // SAFETY: the builder returns its node in a register, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, header_name as *const () as usize, &HEADER_NAME) }?;
    std::mem::forget(hook);
    TAKES_NAME.store(takes_name(image, target), Ordering::Relaxed);
    if TAKES_NAME.load(Ordering::Relaxed) {
        labels::install();
    }
    natives::register("setIrcColors", |args| {
        let irc = Irc::parse(&args[0]);
        if irc.is_some() {
            roles::watch();
        }
        RULES.write().unwrap_or_else(|error| error.into_inner()).irc = irc;
        redraw();
        Ok(Value::Null)
    });
    natives::register("setRoleColors", |args| {
        let on = |name: &str| args[0][name] == true;
        let shown = Roles {
            mentions: on("chatMentions"),
            headers: on("memberList"),
            voice: on("voiceUsers"),
            text: args[0]["messageText"]
                .as_u64()
                .map_or(0, |percent| percent.min(100) as u8),
        };
        if shown != Roles::NONE {
            roles::watch();
        }
        RULES.write().unwrap_or_else(|error| error.into_inner()).roles = shown;
        redraw();
        Ok(Value::Null)
    });
    natives::register("setColoredNamesWithDots", |args| {
        let both = args[0] == true;
        if both {
            roles::watch();
        }
        RULES.write().unwrap_or_else(|error| error.into_inner()).both_styles = both;
        redraw();
        Ok(Value::Null)
    });
    natives::register("setUserNameColors", |args| {
        let users = user_colors(&args[0]);
        RULES.write().unwrap_or_else(|error| error.into_inner()).users = users;
        redraw();
        Ok(Value::Null)
    });
    natives::register("nameColor", |args| {
        let (Some(user), guild) = (super::id(&args[0]), super::id(&args[1]).unwrap_or(0)) else {
            return Ok(Value::Null);
        };
        roles::watch();
        Ok(plain_color(guild, user).map_or(Value::Null, |[h, s, l, _]| {
            json!(format!("hsl({:.1}, {:.1}%, {:.1}%)", h * 360.0, s * 100.0, l * 100.0))
        }))
    });
    Ok(format!("at {:#x}", target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_header_name_builder() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let target = locate_header_name(&image).expect(variable);
            arguments::forwards(&image, target, HEADER_ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("header name builder")));
            assert!(takes_name(&image, target), "{variable}: name");
            Pins::open(&image, "chat_names").pin("header_name", Address(target - image.base));
        }
    }

    #[test]
    fn xxh64_matches_the_reference_vectors() {
        assert_eq!(xxh64(b""), 0xef46_db37_51d8_e999);
        assert_eq!(xxh64(b"a"), 0xd24e_c4f1_a98c_6e5b);
        assert_eq!(xxh64(b"abc"), 0x44bc_2cf5_ad77_0999);
        assert_eq!(xxh64(b"Nobody inspects the spammish repetition"), 0xfbce_a83c_8a37_8bf1);
    }

    #[test]
    fn irc_colors_follow_their_settings() {
        let user = 848339671629299742;
        let irc = |more: Value| {
            let mut options = json!({ "lightness": 70, "saturation": 100, "seed": "", "memberListColors": true });
            options
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            Irc::parse(&options).unwrap()
        };
        let red = Some([0.0, 1.0, 0.5, 1.0]);
        let plain = irc(json!({}));
        let [hue, saturation, lightness, alpha] = plain.color(Place::Chat, 5, user, red).unwrap();
        assert_eq!((hue * 360.0).round() as u64, xxh64(b"848339671629299742") % 360);
        assert_eq!([saturation, lightness, alpha], [1.0, 0.7, 1.0]);
        assert_ne!(
            irc(json!({ "seed": "x" })).color(Place::Chat, 5, user, None),
            plain.color(Place::Chat, 5, user, None)
        );
        let uncolored = irc(json!({ "applyColorOnlyToUsersWithoutColor": true }));
        assert_eq!(uncolored.color(Place::Chat, 5, user, red), None);
        assert!(uncolored.color(Place::Chat, 5, user, None).is_some());
        let dms = irc(json!({ "applyColorOnlyInDms": true }));
        assert_eq!(dms.color(Place::Chat, 5, user, None), None);
        assert!(dms.color(Place::Chat, 0, user, None).is_some());
        let chat = irc(json!({ "memberListColors": false }));
        assert_eq!(chat.color(Place::MemberList, 5, user, None), None);
        assert!(chat.color(Place::Chat, 5, user, None).is_some());
        assert_eq!(Irc::parse(&Value::Null), None);
    }

    #[test]
    fn an_absent_color_reads_as_none() {
        let some = NameColor::new([0.5, 1.0, 0.25, 1.0]);
        let none = NameColor { some: 0, ..some };
        // SAFETY: both are laid out as Phoenix's `Option<Hsla>`.
        unsafe {
            assert_eq!(NameColor::read(std::ptr::from_ref(&some) as usize), Some(some.hsla));
            assert_eq!(NameColor::read(std::ptr::from_ref(&none) as usize), None);
            assert_eq!(NameColor::read(0), None);
        }
    }

    #[test]
    fn colors_of_single_users_are_read_and_yield_to_a_role_unless_told_not_to() {
        let users = user_colors(&json!({
            "1": { "color": "#ff0000", "overRole": false },
            "2": { "color": "#336699", "overRole": true },
            "3": { "color": "red" },
            "me": { "color": "ffffff" },
        }));
        assert_eq!(users.keys().copied().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(users[&1], ([0.0, 1.0, 0.5, 1.0], false));
        assert!(users[&2].1);

        let role = Some([0.5, 0.5, 0.5, 1.0]);
        let before = std::mem::replace(&mut RULES.write().unwrap().users, users.clone());
        let shown = |user, native| color(Place::Chat, 0, user, native);
        let answers = [shown(1, None), shown(1, role), shown(2, role), shown(9, None)];
        RULES.write().unwrap().users = before;
        assert_eq!(answers, [Some(users[&1].0), None, Some(users[&2].0), None]);
    }
}
