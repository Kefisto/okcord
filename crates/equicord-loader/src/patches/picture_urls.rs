// Phoenix builds the CDN address of each kind of picture in one function per kind. The user banner and avatar
// decoration builders can hand out another address (USRBG, Decor), and all of them can be told that an animated hash
// may play (AlwaysAnimate). Adapted from PhoeCord's hooks/cdn.rs and table/pictures.rs (GPL-3.0-or-later).

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{PoisonError, RwLock};

use serde_json::Value;

use super::locate::functions_referencing;
use crate::api::settings_model;
use crate::plugins::natives;
use crate::utils::arguments::{self, Abi};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

const LARGEST_BUILDER: usize = 0x1000;
// Another function loads the avatar templates too, for its one caller.
const FEWEST_CALLERS: usize = 4;
const MOST_OVERRIDES: usize = 20_000;
const LONGEST_URL: usize = 2048;
// Phoenix decodes data addresses itself, and copies the address of a picture each time it draws it.
const LONGEST_DATA: usize = 2 << 20;
const DATA_KINDS: [&str; 4] = ["png", "gif", "webp", "jpeg"];
const LONGEST_ASSET: usize = 256;

// The options record: size, scale, whether an animated hash plays, and one byte the builder itself writes.
const OPTIONS: usize = 12;
const ANIMATED: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Builder {
    Avatar,
    UserBanner,
    GuildBanner,
    ChannelIcon,
    GuildIcon,
    Decoration,
}

const BUILDERS: [Builder; 6] = [
    Builder::Avatar,
    Builder::UserBanner,
    Builder::GuildBanner,
    Builder::ChannelIcon,
    Builder::GuildIcon,
    Builder::Decoration,
];

impl Builder {
    fn name(self) -> &'static str {
        match self {
            Builder::Avatar => "avatar",
            Builder::UserBanner => "user_banner",
            Builder::GuildBanner => "guild_banner",
            Builder::ChannelIcon => "channel_icon",
            Builder::GuildIcon => "guild_icon",
            Builder::Decoration => "decoration",
        }
    }

    // A format string is stored as pieces with their length in front, 0xc0 stands for an argument.
    fn templates(self) -> &'static [&'static [u8]] {
        match self {
            Builder::Avatar => &[b"\x08avatars/\xc0", b"\x06users/\xc0\x08/avatars"],
            Builder::UserBanner => &[b"\x08banners/\xc0", b"\x06users/\xc0\x08/banners"],
            Builder::GuildBanner => &[b"\x08banners/\xc0", b"\x07guilds/\xc0\x08/banners"],
            Builder::ChannelIcon => &[b"\x0echannel-icons/\xc0", b"\x09channels/\xc0\x06/icons"],
            Builder::GuildIcon => &[b"\x06icons/\xc0", b"\x07guilds/\xc0\x06/icons"],
            Builder::Decoration => &[b"\xc0\x1b/avatar-decoration-presets/"],
        }
    }

    fn arguments(self, abi: Abi) -> usize {
        match self {
            Builder::Avatar => 8,
            Builder::UserBanner | Builder::ChannelIcon => 6,
            // The scale is a float, which has registers of its own in the System V ABI.
            Builder::GuildBanner if abi == Abi::Win64 => 7,
            Builder::GuildBanner => 6,
            Builder::GuildIcon => 7,
            Builder::Decoration => 5,
        }
    }

    fn detour(self) -> usize {
        match self {
            Builder::Avatar => avatar as *const () as usize,
            Builder::UserBanner => user_banner as *const () as usize,
            Builder::GuildBanner => guild_banner as *const () as usize,
            Builder::ChannelIcon => channel_icon as *const () as usize,
            Builder::GuildIcon => guild_icon as *const () as usize,
            Builder::Decoration => decoration as *const () as usize,
        }
    }

    fn original(self) -> &'static AtomicUsize {
        static ORIGINALS: [AtomicUsize; BUILDERS.len()] = [const { AtomicUsize::new(0) }; BUILDERS.len()];
        &ORIGINALS[self as usize]
    }
}

fn locate(image: &Image, builder: Builder) -> Result<usize, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let mut found: Option<BTreeSet<usize>> = None;
    for template in builder.templates() {
        let users: BTreeSet<usize> = functions_referencing(image, template)
            .into_iter()
            .filter(|&function| {
                image
                    .function_bounds(function)
                    .is_some_and(|(start, end)| end - start <= LARGEST_BUILDER)
            })
            .collect();
        found = Some(match found {
            Some(before) => &before & &users,
            None => users,
        });
    }
    let mut found: Vec<usize> = found.unwrap_or_default().into_iter().collect();
    if found.len() > 1 {
        found.retain(|&function| image.callers(function).len() >= FEWEST_CALLERS);
    }
    let [target] = found[..] else {
        return Err(format!("not unique ({} matches)", found.len()));
    };
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("entry"))?;
    arguments::forwards(image, target, builder.arguments(abi)).map_err(|refusal| refusal.describe("entry"))?;
    Ok(target)
}

#[derive(Default)]
struct Overrides {
    avatars: Option<HashMap<u64, String>>,
    banners: Option<HashMap<u64, String>>,
    decorations: Option<HashMap<String, String>>,
}

static OVERRIDES: RwLock<Overrides> = RwLock::new(Overrides {
    avatars: None,
    banners: None,
    decorations: None,
});
static ICONS_PLAY: AtomicBool = AtomicBool::new(false);
static GUILD_BANNERS_PLAY: AtomicBool = AtomicBool::new(false);

fn read_settings() {
    let on = settings_model::get_or("plugins.AlwaysAnimate.enabled", false);
    ICONS_PLAY.store(
        on && settings_model::get_or("plugins.AlwaysAnimate.icons", true),
        Ordering::Relaxed,
    );
    GUILD_BANNERS_PLAY.store(
        on && settings_model::get_or("plugins.AlwaysAnimate.serverBanners", true),
        Ordering::Relaxed,
    );
}

fn setting_changed(key: &str) {
    if key.starts_with("plugins.AlwaysAnimate.") {
        read_settings();
    }
}

type Text = [usize; 3];

// Phoenix's own record is only read, the copy lives as long as the call.
fn playing(options: *const u8, copy: &mut [u8; OPTIONS]) -> *const u8 {
    if options.is_null() || !ICONS_PLAY.load(Ordering::Relaxed) {
        return options;
    }
    // SAFETY: every caller of a builder passes a record of this size.
    unsafe { std::ptr::copy_nonoverlapping(options, copy.as_mut_ptr(), OPTIONS) };
    copy[ANIMATED] = 1;
    copy.as_ptr()
}

// Puts another address into the String a builder just returned. Without memory for it the built one stays.
fn replace(out: *mut Text, url: &str) {
    let memory = crate::components::gpui::allocate(1, url.len());
    if memory.is_null() {
        return;
    }
    // SAFETY: `out` is the String the builder wrote for its caller, `memory` holds `url.len()` bytes of the allocator
    // the caller frees it with.
    unsafe {
        let [capacity, text, _] = out.read();
        std::ptr::copy_nonoverlapping(url.as_ptr(), memory, url.len());
        out.write([url.len(), memory as usize, url.len()]);
        if capacity != 0 {
            super::no_mosaic::deallocate(text as *mut u8, capacity, 1);
        }
    }
}

extern "C-unwind" fn avatar(
    out: *mut Text,
    config: usize,
    user: u64,
    hash: *const u8,
    hash_len: usize,
    discriminator: *const u8,
    discriminator_len: usize,
    options: *const u8,
) -> *mut Text {
    type Build =
        extern "C-unwind" fn(*mut Text, usize, u64, *const u8, usize, *const u8, usize, *const u8) -> *mut Text;
    // SAFETY: set before the entry is patched.
    let original: Build = unsafe { std::mem::transmute(Builder::Avatar.original().load(Ordering::Acquire)) };
    let mut copy = [0; OPTIONS];
    let options = playing(options, &mut copy);
    let returned = original(
        out,
        config,
        user,
        hash,
        hash_len,
        discriminator,
        discriminator_len,
        options,
    );
    let overrides = OVERRIDES.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(url) = overrides.avatars.as_ref().and_then(|avatars| avatars.get(&user)) {
        replace(out, url);
    }
    returned
}

type BuildById = extern "C-unwind" fn(*mut Text, usize, u64, *const u8, usize, *const u8) -> *mut Text;

extern "C-unwind" fn user_banner(
    out: *mut Text,
    config: usize,
    user: u64,
    hash: *const u8,
    hash_len: usize,
    options: *const u8,
) -> *mut Text {
    // SAFETY: set before the entry is patched.
    let original: BuildById = unsafe { std::mem::transmute(Builder::UserBanner.original().load(Ordering::Acquire)) };
    let mut copy = [0; OPTIONS];
    let returned = original(out, config, user, hash, hash_len, playing(options, &mut copy));
    let overrides = OVERRIDES.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(url) = overrides.banners.as_ref().and_then(|banners| banners.get(&user)) {
        replace(out, url);
    }
    returned
}

extern "C-unwind" fn channel_icon(
    out: *mut Text,
    config: usize,
    channel: u64,
    hash: *const u8,
    hash_len: usize,
    options: *const u8,
) -> *mut Text {
    // SAFETY: set before the entry is patched.
    let original: BuildById = unsafe { std::mem::transmute(Builder::ChannelIcon.original().load(Ordering::Acquire)) };
    let mut copy = [0; OPTIONS];
    original(out, config, channel, hash, hash_len, playing(options, &mut copy))
}

extern "C-unwind" fn guild_icon(
    out: *mut Text,
    config: usize,
    guild: u64,
    hash: *const u8,
    hash_len: usize,
    options: *const u8,
    lossless: u8,
) -> *mut Text {
    type Build = extern "C-unwind" fn(*mut Text, usize, u64, *const u8, usize, *const u8, u8) -> *mut Text;
    // SAFETY: set before the entry is patched.
    let original: Build = unsafe { std::mem::transmute(Builder::GuildIcon.original().load(Ordering::Acquire)) };
    let mut copy = [0; OPTIONS];
    original(
        out,
        config,
        guild,
        hash,
        hash_len,
        playing(options, &mut copy),
        lossless,
    )
}

extern "C-unwind" fn guild_banner(
    out: *mut Text,
    config: usize,
    guild: u64,
    hash: *const u8,
    hash_len: usize,
    scale: f32,
    animated: u8,
) -> *mut Text {
    type Build = extern "C-unwind" fn(*mut Text, usize, u64, *const u8, usize, f32, u8) -> *mut Text;
    // SAFETY: set before the entry is patched.
    let original: Build = unsafe { std::mem::transmute(Builder::GuildBanner.original().load(Ordering::Acquire)) };
    let animated = animated | u8::from(GUILD_BANNERS_PLAY.load(Ordering::Relaxed));
    original(out, config, guild, hash, hash_len, scale, animated)
}

extern "C-unwind" fn decoration(
    out: *mut Text,
    config: usize,
    asset: *const u8,
    asset_len: usize,
    options: *const u8,
) -> *mut Text {
    type Build = extern "C-unwind" fn(*mut Text, usize, *const u8, usize, *const u8) -> *mut Text;
    // SAFETY: set before the entry is patched.
    let original: Build = unsafe { std::mem::transmute(Builder::Decoration.original().load(Ordering::Acquire)) };
    let mut copy = [0; OPTIONS];
    let returned = original(out, config, asset, asset_len, playing(options, &mut copy));
    let overrides = OVERRIDES.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(decorations) = &overrides.decorations
        && !asset.is_null()
        && (1..=LONGEST_ASSET).contains(&asset_len)
        // SAFETY: the builder just read the asset from the same pointer and length.
        && let Ok(asset) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(asset, asset_len) })
        && let Some(url) = decorations.get(asset)
    {
        replace(out, url);
    }
    returned
}

fn is_picture_data(url: &str) -> bool {
    url.len() <= LONGEST_DATA
        && url
            .strip_prefix("data:image/")
            .and_then(|rest| rest.split_once(";base64,"))
            .is_some_and(|(kind, data)| {
                DATA_KINDS.contains(&kind)
                    && !data.is_empty()
                    && data
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
            })
}

fn usable(url: &str) -> bool {
    if url.starts_with("data:") {
        return is_picture_data(url);
    }
    url.len() <= LONGEST_URL
        && url.strip_prefix("https://").is_some_and(|rest| !rest.is_empty())
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn put<K: Eq + std::hash::Hash>(
    kept: &mut Option<HashMap<K, String>>,
    key: K,
    url: Option<&str>,
) -> Result<Value, String> {
    let kept = kept.get_or_insert_default();
    let Some(url) = url else {
        kept.remove(&key);
        return Ok(Value::Bool(true));
    };
    if !usable(url) {
        return Err("expected an https address or a picture as base64 data".to_owned());
    }
    if kept.len() >= MOST_OVERRIDES && !kept.contains_key(&key) {
        return Ok(Value::Bool(false));
    }
    kept.insert(key, url.to_owned());
    Ok(Value::Bool(true))
}

fn set_user_avatar(args: &Value) -> Result<Value, String> {
    let user = args[0]
        .as_str()
        .and_then(|user| user.parse().ok())
        .ok_or("setUserAvatar expects a user id")?;
    let mut overrides = OVERRIDES.write().unwrap_or_else(PoisonError::into_inner);
    put(&mut overrides.avatars, user, args[1].as_str())
}

fn set_user_banner(args: &Value) -> Result<Value, String> {
    let user = args[0]
        .as_str()
        .and_then(|user| user.parse().ok())
        .ok_or("setUserBanner expects a user id")?;
    let mut overrides = OVERRIDES.write().unwrap_or_else(PoisonError::into_inner);
    put(&mut overrides.banners, user, args[1].as_str())
}

fn user_banner_override(args: &Value) -> Result<Value, String> {
    let user: Option<u64> = args[0].as_str().and_then(|user| user.parse().ok());
    let overrides = OVERRIDES.read().unwrap_or_else(PoisonError::into_inner);
    let url = overrides.banners.as_ref().and_then(|banners| banners.get(&user?));
    Ok(url.map_or(Value::Null, |url| Value::from(url.as_str())))
}

fn set_avatar_decoration(args: &Value) -> Result<Value, String> {
    let asset = args[0]
        .as_str()
        .filter(|asset| (1..=LONGEST_ASSET).contains(&asset.len()))
        .ok_or("setAvatarDecoration expects an asset")?;
    let mut overrides = OVERRIDES.write().unwrap_or_else(PoisonError::into_inner);
    put(&mut overrides.decorations, asset.to_owned(), args[1].as_str())
}

pub fn install(image: &Image) -> String {
    read_settings();
    settings_model::on_change(setting_changed);
    let mut done = Vec::new();
    for builder in BUILDERS {
        let name = builder.name();
        let hooked = locate(image, builder).and_then(|target| {
            // SAFETY: `target` is the one function that loads the templates of this picture, and the detour takes and
            // forwards every argument it reads.
            let hook = unsafe { Hook::install(target, builder.detour(), builder.original()) }?;
            std::mem::forget(hook);
            Ok(target)
        });
        match hooked {
            Ok(target) => {
                match builder {
                    Builder::Avatar => natives::register("setUserAvatar", set_user_avatar),
                    Builder::UserBanner => {
                        natives::register("setUserBanner", set_user_banner);
                        natives::register("userBannerOverride", user_banner_override);
                    }
                    Builder::Decoration => natives::register("setAvatarDecoration", set_avatar_decoration),
                    _ => {}
                }
                done.push(format!("{name} at {:#x}", target - image.base));
            }
            Err(error) => done.push(format!("{name} off, {error}")),
        }
    }
    format!("picture urls: {}", done.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_every_builder() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let mut pins = crate::utils::pins::Pins::open(&image, "picture_urls");
            for builder in BUILDERS {
                let name = builder.name();
                let target = locate(&image, builder);
                if variable == "EQUICORD_TEST_PE" {
                    assert!(target.is_ok(), "{name}: {target:?}");
                }
                pins.pin(
                    name,
                    target
                        .ok()
                        .map(|target| crate::utils::pins::Address(target - image.base)),
                );
            }
        }
    }

    #[test]
    fn only_clean_https_and_picture_data_addresses_are_kept() {
        let mut kept = None;
        assert!(put(&mut kept, 1u64, Some("https://example.org/a.png")).is_ok());
        for bad in [
            "",
            "https://",
            "http://example.org/a.png",
            "file:///c:/a.png",
            "https://example.org/a b",
            "data:image/svg+xml;base64,AAAA",
            "data:image/png,AAAA",
            "data:image/png;base64,",
            "data:image/png;base64,AA AA",
        ] {
            assert!(put(&mut kept, 1u64, Some(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(
            kept.as_ref().unwrap().get(&1).map(String::as_str),
            Some("https://example.org/a.png")
        );
        assert!(put(&mut kept, 1u64, Some("data:image/png;base64,iVBORw0KGgo=")).is_ok());
        put(&mut kept, 1u64, None).unwrap();
        assert!(kept.unwrap().is_empty());
    }

    #[test]
    fn the_copy_plays_and_the_record_stays() {
        let record = [0x50, 0, 0, 0, 0, 0, 0x80, 0x3f, 0, 1, 0, 0];
        let mut copy = [0; OPTIONS];
        ICONS_PLAY.store(false, Ordering::Relaxed);
        assert_eq!(playing(record.as_ptr(), &mut copy), record.as_ptr());
        ICONS_PLAY.store(true, Ordering::Relaxed);
        assert_eq!(playing(record.as_ptr(), &mut copy), copy.as_ptr());
        ICONS_PLAY.store(false, Ordering::Relaxed);
        assert_eq!(copy, [0x50, 0, 0, 0, 0, 0, 0x80, 0x3f, 1, 1, 0, 0]);
        assert_eq!(record[ANIMATED], 0);
    }
}
