// The tooltip of a server in the server list. One function draws what goes under its name, who is in voice or why your
// membership waits, or nothing. MemberCount's counts go below that. It also draws "Invites paused for this server" when
// a byte of the tooltip says so, which its builder only sets for members who may manage the server, so ShowHiddenThings
// sets it for the others.
// PhoeCord (GPL-3.0-or-later) found the render and draws its MemberCount there, see its hooks/server_tooltip.rs.

use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, OnceLock, PoisonError, RwLock};

use serde_json::Value as Json;

use crate::api::{SharedString, settings_model, state};
use crate::components::gpui::{self, Div, Gpui};
use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments::{Refusal, forwards};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

const ONLINE: [f32; 4] = [139.0 / 360.0, 0.66, 0.39, 1.0];
const MEMBERS: [f32; 4] = [228.0 / 360.0, 0.06, 0.53, 1.0];

static RENDER_TRAMP: AtomicUsize = AtomicUsize::new(0);
static FIELDS: OnceLock<Found> = OnceLock::new();
static COUNTS: LazyLock<RwLock<HashMap<u64, [Option<String>; 2]>>> = LazyLock::new(RwLock::default);

type Element = [u64; 4];
type Render = extern "C-unwind" fn(*mut Element, *mut u8, *mut c_void, *mut c_void) -> *mut Element;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Found {
    render: usize,
    guild: usize,
    invites_paused: usize,
}

// The server's id is the one word of the tooltip it hands on to other functions, and the flag its one byte.
fn locate(image: &Image) -> Result<Found, String> {
    let renders: Vec<usize> = functions_referencing(image, b"INVITES_DISABLED_TOOLTIP")
        .intersection(&functions_referencing(
            image,
            b"GUILD_JOIN_REQUEST_STATUS_TOOLTIP_PENDING",
        ))
        .copied()
        .collect();
    let [render] = renders[..] else {
        return Err(format!("{} server tooltips, expected 1", renders.len()));
    };
    let (start, end) = image
        .function_bounds(render)
        .ok_or("the server tooltip has no bounds")?;
    let (mut guilds, mut flags) = (BTreeSet::new(), BTreeSet::new());
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(_) => guilds.extend((0..4).filter_map(|argument| match state.argument(argument) {
                Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    size: 8,
                } => Some(offset),
                _ => None,
            })),
            Op::Load { mem, size: 1, .. } => {
                if let Value::Offset {
                    from: Holder::Argument(1),
                    offset,
                } = state.address(mem, 0)
                {
                    flags.insert(offset);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let one = |offsets: &BTreeSet<i64>, name: &str| match offsets.iter().copied().collect::<Vec<_>>()[..] {
        [offset] if offset > 0 => Ok(offset as usize),
        _ => Err(format!("the server tooltip has no single {name}, found {offsets:x?}")),
    };
    // The Linux build indexes an array on its own stack, which the check cannot tell from an argument.
    match forwards(image, render, 4) {
        Ok(()) | Err(Refusal::IndexedStackRead(_)) => {}
        Err(refusal) => return Err(refusal.describe("server tooltip")),
    }
    Ok(Found {
        render,
        guild: one(&guilds, "server id")?,
        invites_paused: one(&flags, "invites paused flag")?,
    })
}

fn part(g: &Gpui, text: &str, color: [f32; 4]) -> Div {
    let dot = g.style(g.div(), |style| {
        style.px::<2>(style.layout.size, 8.0);
        style.flex_shrink(0.0);
        style.px::<4>(style.layout.corner_radii, 4.0);
        style.background(color);
    });
    let line = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.align_items, 4u8);
        style.px::<2>(style.layout.gap, 6.0);
    });
    let text = g.text_shared(SharedString::owned(text), 14.0, 500.0, color);
    g.child(g.child(line, dot), text)
}

fn add_counts(out: *mut Element, app: *mut c_void, counts: &[Option<String>; 2]) {
    let g = Gpui;
    gpui::render_with_app(app, || {
        let mut line = g.style(g.flex(g.div()), |style| {
            style.px::<2>(style.layout.gap, 12.0);
        });
        for (text, color) in counts.iter().zip([ONLINE, MEMBERS]) {
            if let Some(text) = text {
                line = g.child(line, part(&g, text, color));
            }
        }
        let mut column = g.style(g.flex_col(g.flex(g.div())), |style| {
            style.px::<2>(style.layout.gap, 4.0);
        });
        // SAFETY: the render wrote its element to `out`, or a first word of zero for none. The column takes it over.
        unsafe {
            if (*out)[0] != 0 {
                column = g.push_any(column, out.read());
            }
        }
        g.into_any(g.child(column, line), out.cast());
    });
}

fn shows_paused_invites(guild: u64) -> bool {
    settings_model::get_or("plugins.ShowHiddenThings.enabled", false)
        && settings_model::get_or("plugins.ShowHiddenThings.showInvitesPaused", true)
        && state::guild_has_feature(guild, "INVITES_DISABLED")
}

extern "C-unwind" fn render_detour(
    out: *mut Element,
    tooltip: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut Element {
    // SAFETY: set before the entry is patched.
    let original: Render = unsafe { std::mem::transmute(RENDER_TRAMP.load(Ordering::Acquire)) };
    let guild = FIELDS.get().map(|found| {
        // SAFETY: the locator read both fields off the render itself, which gets the tooltip on the UI thread.
        unsafe {
            let guild = tooltip.add(found.guild).cast::<u64>().read_unaligned();
            if std::panic::catch_unwind(|| shows_paused_invites(guild)).unwrap_or(false) {
                tooltip.add(found.invites_paused).write(1);
            }
            guild
        }
    });
    let ret = original(out, tooltip, window, app);
    let counts = guild.and_then(|guild| {
        let counts = COUNTS.read().unwrap_or_else(PoisonError::into_inner);
        counts.get(&guild).cloned()
    });
    if let Some(counts) = counts
        && gpui::is_ready()
    {
        let _ = std::panic::catch_unwind(|| add_counts(out, app, &counts));
    }
    ret
}

fn set_counts(args: &Json) -> Result<Json, String> {
    let mut counts = COUNTS.write().unwrap_or_else(PoisonError::into_inner);
    if args[0].is_null() {
        counts.clear();
        return Ok(Json::Null);
    }
    let guild = args[0]
        .as_str()
        .and_then(|id| id.parse().ok())
        .ok_or("setServerTooltipCounts expects a server id")?;
    let texts = [1, 2].map(|index| args[index].as_str().map(str::to_owned));
    if texts.iter().any(Option::is_some) {
        counts.insert(guild, texts);
    } else {
        counts.remove(&guild);
    }
    Ok(Json::Null)
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("server_tooltip: {err}"),
    };
    let _ = FIELDS.set(found);
    // SAFETY: the render takes the four arguments the detour passes on and returns its output pointer.
    match unsafe { Hook::install(found.render, render_detour as *const () as usize, &RENDER_TRAMP) } {
        Ok(hook) => {
            std::mem::forget(hook);
            natives::register("setServerTooltipCounts", set_counts);
            format!("server_tooltip: hooked at {:#x}", found.render - image.base)
        }
        Err(err) => format!("server_tooltip: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn counts_are_kept_per_server_until_they_are_taken_back() {
        let kept = || super::COUNTS.read().unwrap().get(&848339671629299742).cloned();
        super::set_counts(&json!(["848339671629299742", "5 Online", "12 Members"])).unwrap();
        assert_eq!(
            kept(),
            Some([Some("5 Online".to_owned()), Some("12 Members".to_owned())])
        );
        super::set_counts(&json!(["848339671629299742", null, null])).unwrap();
        assert_eq!(kept(), None);
        assert!(super::set_counts(&json!(["general"])).is_err());
    }

    #[test]
    fn locates_the_server_tooltip() {
        use crate::utils::pins::{Address, Offset, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "server_tooltip");
            pins.pin("render", Address(found.render - image.base));
            pins.pin("guild_offset", Offset(found.guild));
            pins.pin("invites_paused_offset", Offset(found.invites_paused));
        }
    }
}
