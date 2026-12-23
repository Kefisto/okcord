//! What the chat plugins need from Phoenix: name colors, the typing line, reaction buttons and the pane's own
//! reply and edit commands. Every surface is located and hooked on its own, so one that moved leaves the others.

mod channels;
pub(crate) mod edits;
mod emojis;
mod hover_bar;
pub(crate) mod labels;
mod limit_banner;
mod mention_avatars;
mod mentions;
pub(crate) mod names;
pub(crate) mod pane;
mod pane_steps;
mod previews;
mod quick_reactions;
mod reactions;
mod roles;
mod row;
mod search_menu;
mod stickers;
mod super_reactions;
mod typing;
pub(crate) mod uploads;
mod voice_names;

use serde_json::Value;

use crate::utils::image::{Image, Slots};
use crate::utils::ops::Target;

pub(crate) use roles::role_color;
pub(crate) use row::{enter_row, leave_row};

fn id(value: &Value) -> Option<u64> {
    value
        .as_str()
        .and_then(|id| id.parse().ok())
        .filter(|&id| crate::plugin_api::extensions::is_snowflake(id))
}

/// The function a call goes to, straight or through a slot of the image.
pub(crate) fn called(image: &Image, target: Target) -> Option<usize> {
    match target {
        Target::Direct(at) => Some(at),
        Target::Slot(slot) => image.slot(slot, Slots::InImage),
        Target::Register(_) | Target::Memory(_) => None,
    }
}

/// GPUI's hue, saturation, lightness and alpha of a `0xRRGGBB` color.
fn hsla(rgb: u32) -> [f32; 4] {
    let [r, g, b] = [16, 8, 0].map(|shift| ((rgb >> shift) & 0xff) as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (range, lightness) = (max - min, (max + min) / 2.0);
    if range == 0.0 {
        return [0.0, 0.0, lightness, 1.0];
    }
    let saturation = range / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if max == r {
        ((g - b) / range).rem_euclid(6.0)
    } else if max == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    [hue / 6.0, saturation, lightness, 1.0]
}

fn report(what: &str, installed: Result<String, String>) -> String {
    match installed {
        Ok(done) => format!("chat: {what} {done}"),
        Err(error) => format!("chat: {what} off ({error})"),
    }
}

/// Goes in before the member list decorators, whose hook rewrites the start of the DM name builder this one reads.
pub fn install_channel_rows(image: &Image) -> String {
    if image.arm64 {
        return "chat: channel rows are not located on arm64".to_owned();
    }
    report("channel rows", channels::install(image))
}

pub fn install(image: &Image) -> Vec<String> {
    if image.arm64 {
        return vec!["chat: names, typing, reactions and replies are not located on arm64".to_owned()];
    }
    vec![
        report("message fields", row::install(image)),
        report("name colors", names::install(image)),
        report("voice user names", voice_names::install(image)),
        report("mention colors", mentions::install(image)),
        report("mention avatars", mention_avatars::install(image)),
        report("emoji suggestions", emojis::install(image)),
        report("typing line", typing::install(image)),
        report("reaction buttons", reactions::install(image)),
        report("reply previews", previews::install(image)),
        report("message buttons", hover_bar::install(image)),
        report("limit banner", limit_banner::install(image)),
        report("quick reaction count", quick_reactions::install(image)),
        report("search result menu", search_menu::install(image)),
        report("draft uploads", uploads::install(image)),
        report("sticker pick", stickers::install(image)),
        report("super reaction toggle", super_reactions::install(image)),
        report("reply and edit", pane::install(image)),
        report("open edit", edits::install(image)),
    ]
}

#[cfg(test)]
mod tests {
    use super::hsla;

    #[test]
    fn a_role_color_becomes_gpuis_hsla() {
        assert_eq!(hsla(0xff0000), [0.0, 1.0, 0.5, 1.0]);
        assert_eq!(hsla(0x808080)[1], 0.0);
        let [h, s, l, a] = hsla(0x3498db);
        assert!((h * 360.0 - 204.07).abs() < 0.1 && (s - 0.6987).abs() < 0.001 && (l - 0.5314).abs() < 0.001);
        assert_eq!(a, 1.0);
    }
}
