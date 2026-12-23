//! BetterRoleDot: a click on a role dot copies the role's color. The dot is a GPUI component, whose render every crate
//! that draws one has a copy of. A role in a profile is a leyline element, which takes the click as a message.

use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::{Value, json};

use crate::components::gpui::{self, Gpui};
use crate::components::theme_engine::hsl_to_rgba_u32;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

/// Where the element goes, the dot, the window and the app.
const ARGUMENTS: usize = 4;
const MOST_DOTS: usize = 8;
const COLOR_SIZE: u8 = 16;

static DOTS: [AtomicUsize; MOST_DOTS] = [const { AtomicUsize::new(0) }; MOST_DOTS];
static COLORS: OnceLock<Vec<usize>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static IN_PROFILES: AtomicBool = AtomicBool::new(false);

/// The copies of the dot's render and where the dot each of them borrows has its color.
fn locate(image: &Image) -> Result<Vec<(usize, usize)>, String> {
    const TOOLTIP_COLUMN: u32 = 21;
    let mut dots = Vec::new();
    for (start, end) in image.functions_at_column(b"discord-desktop-kit/src/role_dot.rs", TOOLTIP_COLUMN) {
        // The color is the first thing it reads out of the dot.
        let color = flow::walk(image, start, end, |insn, state| match insn.op {
            Op::Load {
                mem, size: COLOR_SIZE, ..
            } => match state.address(mem, 0) {
                flow::Value::Offset {
                    from: Holder::Argument(1),
                    offset,
                } => ControlFlow::Break(usize::try_from(offset).ok()),
                _ => ControlFlow::Continue(()),
            },
            Op::Call(_) => ControlFlow::Break(None),
            _ => ControlFlow::Continue(()),
        })
        .flatten()
        .ok_or_else(|| format!("the role dot at {:#x} reads no color", start - image.base))?;
        arguments::forwards(image, start, ARGUMENTS).map_err(|refusal| refusal.describe("role dot"))?;
        dots.push((start, color));
    }
    dots.sort_unstable();
    if dots.is_empty() || dots.len() > MOST_DOTS {
        return Err(format!("{} role dots found", dots.len()));
    }
    Ok(dots)
}

fn hex([h, s, l, _]: [f32; 4]) -> String {
    format!("#{:06x}", hsl_to_rgba_u32(h * 360.0, s, l, u8::MAX) >> 8)
}

/// Copies the color and says so.
pub fn copy(color: &str) {
    let copied = matches!(natives::call("copyToClipboard", &json!([color])), Ok(done) if done != false);
    let said = if copied {
        "Copied to clipboard!"
    } else {
        "The color could not be copied."
    };
    let _ = natives::call("showToast", &json!([said, if copied { "success" } else { "danger" }]));
}

pub fn copies_in_profiles() -> bool {
    IN_PROFILES.load(Ordering::Relaxed)
}

/// The color a click on a role in a profile copies.
pub fn in_profile(guild: u64, role: u64) -> Option<String> {
    crate::chat::role_color(guild, role).map(hex)
}

/// # Safety
///
/// `out` holds the element Phoenix rendered for a dot of this color, on the UI thread.
unsafe fn clickable(out: *mut [u64; 4], color: [f32; 4]) {
    // SAFETY: the caller's promise.
    if !gpui::is_ready() || out.is_null() || unsafe { (*out)[0] } == 0 {
        return;
    }
    let g = Gpui;
    let dot = g.style(g.div(), |style| style.flex_shrink(0.0));
    // SAFETY: the div takes over the element, and `out` gets the div instead.
    let dot = g.push_any(dot, unsafe { out.read() });
    let dot = g.attach_left_click_owned(dot, &hex(color), |color: &str, _app: *mut c_void| copy(color));
    g.into_any(dot, out.cast());
}

type Render = extern "C-unwind" fn(*mut [u64; 4], *const u8, usize, usize) -> *mut [u64; 4];

extern "C-unwind" fn render<const COPY: usize>(
    out: *mut [u64; 4],
    dot: *const u8,
    window: usize,
    app: usize,
) -> *mut [u64; 4] {
    // SAFETY: set before the entry is patched.
    let original: Render = unsafe { std::mem::transmute(DOTS[COPY].load(Ordering::Acquire)) };
    let color = COLORS
        .get()
        .filter(|_| ENABLED.load(Ordering::Relaxed) && !dot.is_null())
        .and_then(|colors| colors.get(COPY))
        // SAFETY: the locator saw this render read the color from here, before the dot is used up.
        .map(|&at| unsafe { dot.add(at).cast::<[f32; 4]>().read_unaligned() });
    let rendered = original(out, dot, window, app);
    if let Some(color) = color {
        // SAFETY: Phoenix just rendered the dot into `out`.
        let _ = std::panic::catch_unwind(|| unsafe { clickable(out, color) });
    }
    rendered
}

const DETOURS: [Render; MOST_DOTS] = [
    render::<0>,
    render::<1>,
    render::<2>,
    render::<3>,
    render::<4>,
    render::<5>,
    render::<6>,
    render::<7>,
];

pub fn install(image: &Image) -> String {
    if image.arm64 {
        return "role_dot_copy: not located on arm64".to_owned();
    }
    let dots = match locate(image) {
        Ok(dots) => dots,
        Err(error) => return format!("role_dot_copy: off ({error})"),
    };
    let _ = COLORS.set(dots.iter().map(|&(_, color)| color).collect());
    let hooks: Vec<(usize, usize, &AtomicUsize)> = dots
        .iter()
        .zip(DETOURS)
        .zip(&DOTS)
        .map(|((&(at, _), detour), slot)| (at, detour as *const () as usize, slot))
        .collect();
    // SAFETY: each render writes an `AnyElement` to its hidden first argument, and the detours forward all they take.
    if let Err((at, error)) = unsafe { Hook::install_all(&hooks) } {
        return format!("role_dot_copy: off (hook {at} failed: {error})");
    }
    natives::register("setRoleDotCopy", |args| {
        ENABLED.store(args[0]["dots"] == true, Ordering::Relaxed);
        IN_PROFILES.store(args[0]["profiles"] == true, Ordering::Relaxed);
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    format!("role_dot_copy: {} dots hooked", dots.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Count, Pins};

    #[test]
    fn locates_every_role_dot() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let dots = locate(&image).expect(variable);
            assert!(
                dots.iter().all(|&(_, color)| [0x40, 0x58].contains(&color)),
                "{variable}: {dots:x?}"
            );
            let read = dots.iter().map(|&(at, _)| arguments::read_from_registers(&image, at));
            assert_eq!(
                read.max(),
                Some(ARGUMENTS),
                "{variable}: a dot takes its window and app as well"
            );
            let mut pins = Pins::open(&image, "role_dot_copy");
            pins.pin("dot_count", Count(dots.len()));
            pins.pin("first", Address(dots[0].0 - image.base));
        }
    }

    #[test]
    fn a_color_is_copied_as_css_writes_it() {
        assert_eq!(hex([0.0, 1.0, 0.5, 1.0]), "#ff0000");
        assert_eq!(hex([0.0, 0.0, 0.0, 1.0]), "#000000");
    }
}
