//! What plugins draw on a row of the channel list: who types there, a dimmed look and an icon on the right.
//!
//! Phoenix has two builders for a row. The list builds its text channels as leyline elements, and rows with a view of
//! their own as GPUI elements. Both borrow the same state, which starts with what the row shows and has the channel's
//! id in it. The list keeps an element it built, so what changes on it is a view of ours that draws itself again.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::api::SharedString;
use crate::components::gpui::{self, Div, Gpui};
use crate::components::theme_engine::hsl_to_rgba_u32;
use crate::patches::better_activities;
use crate::patches::locate::functions_referencing;
use crate::plugin_api::member_list_decorators::rows::with_tooltip;
use crate::plugin_api::{extensions, message_decorations};
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

const ARGUMENTS: usize = 4;
const LIST_ARGUMENTS: usize = 7;
const MOST_CHANNELS: usize = 1000;
const MOST_LOOKS: usize = 20_000;
const MOST_AVATARS: usize = 3;
const ROW_HEIGHT: f32 = 34.0;
const EDGE: f32 = 8.0;
/// The list's own element is a little wider than the row it shows.
const LIST_EDGE: f32 = 16.0;
const BUTTONS: f32 = 62.0;
const AVATAR: f32 = 16.0;
const DOT: f32 = 5.0;
const MARK: f32 = 16.0;
const GREY: [f32; 4] = [0.6, 0.06, 0.88, 1.0];
const DIMMED: f32 = 0.45;

static ROW: AtomicUsize = AtomicUsize::new(0);
static LIST_ROW: AtomicUsize = AtomicUsize::new(0);
static CHANNEL: OnceLock<usize> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static TYPING: Mutex<Option<HashMap<u64, Indicator>>> = Mutex::new(None);
static LOOKS: Mutex<Option<HashMap<u64, Look>>> = Mutex::new(None);
/// The views whose render built a row.
static VIEWS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, PartialEq)]
struct Indicator {
    avatars: Vec<String>,
    dots: bool,
    tooltip: Option<String>,
}

/// How the row of a channel looks different from Phoenix's own.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    dimmed: bool,
    icon: Option<&'static str>,
    tooltip: Option<String>,
}

fn tooltip_of(value: &Value) -> Option<String> {
    const LONGEST: usize = 256;
    let text: String = value["tooltip"].as_str()?.trim().chars().take(LONGEST).collect();
    (!text.is_empty()).then_some(text)
}

impl Look {
    fn parse(value: &Value) -> Option<Look> {
        let look = Look {
            dimmed: value["dimmed"] == true,
            icon: value["icon"].as_str().and_then(|icon| gpui::interned_asset(icon).ok()),
            tooltip: tooltip_of(value),
        };
        (look.dimmed || look.icon.is_some()).then_some(look)
    }
}

impl Indicator {
    fn parse(value: &Value) -> Option<Indicator> {
        let avatars: Vec<String> = value["avatars"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|url| url.starts_with("https://cdn.discordapp.com/"))
            .take(MOST_AVATARS)
            .map(str::to_owned)
            .collect();
        let dots = value["dots"] == true;
        (dots || !avatars.is_empty()).then(|| Indicator {
            avatars,
            dots,
            tooltip: tooltip_of(value),
        })
    }
}

/// How visible each of the three dots is `ms` into Discord's typing animation.
fn dot_alphas(ms: u64) -> [f32; 3] {
    const CYCLE: u64 = 1400;
    const STAGGER: u64 = 200;
    std::array::from_fn(|dot| {
        let at = (ms + CYCLE - dot as u64 * STAGGER) % CYCLE;
        let rise = 1.0 - (at as f32 / (CYCLE / 2) as f32 - 1.0).abs();
        0.35 + 0.65 * rise
    })
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// What is at the right end of a row.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    typing: Option<Indicator>,
    look: Option<Look>,
}

impl Shown {
    fn of(channel: u64) -> Option<Shown> {
        let typing = TYPING.lock().unwrap_or_else(|error| error.into_inner());
        let looks = LOOKS.lock().unwrap_or_else(|error| error.into_inner());
        let shown = Shown {
            typing: typing.as_ref().and_then(|typing| typing.get(&channel).cloned()),
            look: looks.as_ref().and_then(|looks| looks.get(&channel).cloned()),
        };
        (shown != Shown::default()).then_some(shown)
    }

    fn dimmed(&self) -> bool {
        self.look.as_ref().is_some_and(|look| look.dimmed)
    }
}

/// The right end of a row in the list, as a leyline element. None when a row is only dimmed.
///
/// # Safety
///
/// On the UI thread, while Phoenix builds the row.
unsafe fn list_end(native: &better_activities::Targets, shown: &Shown) -> Option<usize> {
    let icon = shown
        .look
        .as_ref()
        .and_then(|look| Some((look, Gpui::icon_id(look.icon?)?)));
    if shown.typing.is_none() && icon.is_none() {
        return None;
    }
    // SAFETY: each builder takes over the element it is given and returns the one that has it.
    unsafe {
        let scale = native.scale();
        let mut end = native.styled(native.line(3.0), |style| {
            style.put(style.layout.position, 1u8);
            style.px::<1>(style.layout.inset, 0.0);
            style.px::<1>(style.layout.inset + 8, EDGE);
            style.px::<1>(style.layout.inset + 16, 0.0);
        });
        if let Some(typing) = &shown.typing {
            let mut line = native.styled(native.line(3.0), |style| style.flex_shrink(0.0));
            for url in &typing.avatars {
                line = native.push_picture(line, SharedString::owned(url), AVATAR * scale);
            }
            for alpha in dot_alphas(now()).into_iter().filter(|_| typing.dots) {
                let dot = native.styled(native.line(0.0), |style| {
                    style.px::<1>(style.layout.size, DOT);
                    style.px::<1>(style.layout.size + 8, DOT);
                    style.px::<4>(style.layout.corner_radii, DOT / 2.0);
                    style.flex_shrink(0.0);
                    style.background([GREY[0], GREY[1], GREY[2], alpha]);
                });
                line = native.push_element(line, dot);
            }
            end = native.push_element(end, with_tooltip(line, typing.tooltip.as_deref()));
        }
        if let Some((look, icon)) = icon {
            let [h, s, l, a] = GREY;
            let color = hsl_to_rgba_u32(h * 360.0, s, l, (a * 255.0) as u8);
            let mark = native.push_icon(native.line(0.0), icon, color, MARK * scale);
            end = native.push_element(end, with_tooltip(mark, look.tooltip.as_deref()));
        }
        Some(end)
    }
}

/// # Safety
///
/// `element` is the row Phoenix built, whose state is at `state`.
unsafe fn dress(element: usize, state: *const u8) -> Option<usize> {
    if element == 0 || !ENABLED.load(Ordering::Relaxed) || !gpui::is_ready() || state.is_null() {
        return None;
    }
    remember_view(Gpui::rendered_view_id(Gpui::main_window() as *mut c_void));
    // SAFETY: as in `indicate`, the locator saw this row read its channel's id from the same place.
    let channel = unsafe { state.add(*CHANNEL.get()?).cast::<u64>().read_unaligned() };
    let shown = Shown::of(channel);
    let native = better_activities::native()?;
    // SAFETY: the caller's promise, and the row is the kind of element the builders take.
    unsafe {
        let row = if shown.as_ref().is_some_and(Shown::dimmed) {
            native.styled(element, |style| {
                style.put(style.layout.opacity, 1u32);
                style.put(style.layout.opacity + 4, DIMMED);
            })
        } else {
            element
        };
        if message_decorations::hosts_views() {
            return Some(message_decorations::append_drawn(
                row,
                Box::new(move |g| drawn_end(g, channel)),
            ));
        }
        Some(match shown.and_then(|shown| list_end(native, &shown)) {
            Some(end) => native.push_element(row, end),
            None => row,
        })
    }
}

/// What the row of `channel` shows at this moment.
fn drawn_end(g: &Gpui, channel: u64) -> Div {
    remember_view(Gpui::rendered_view_id(Gpui::main_window() as *mut c_void));
    Shown::of(channel)
        .and_then(|shown| end(g, &shown, Some(channel)))
        .unwrap_or_else(|| g.div())
}

fn clicked(channel: &str) {
    crate::bridge::dispatch_event("equicord:channel-row-click", json!({ "channelId": channel }));
}

type ListRow = extern "C-unwind" fn(*const u8, usize, usize, usize, usize, usize, usize) -> usize;

extern "C-unwind" fn list_row(
    state: *const u8,
    theme: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
) -> usize {
    // SAFETY: set before the entry is patched.
    let original: ListRow = unsafe { std::mem::transmute(LIST_ROW.load(Ordering::Acquire)) };
    let built = original(state, theme, a, b, c, d, e);
    // SAFETY: Phoenix just built this row from `state` and hands it over.
    std::panic::catch_unwind(|| unsafe { dress(built, state) })
        .unwrap_or_default()
        .unwrap_or(built)
}

/// The same as `list_end` for a row that is a GPUI element. Its tooltips take the clicks of the row, so only the row of a
/// `channel` that a click can open has them.
fn end(g: &Gpui, shown: &Shown, channel: Option<u64>) -> Option<Div> {
    let typing = shown.typing.as_ref();
    let icon = shown.look.as_ref().and_then(|look| look.icon);
    let with_tooltip = |part: Div, kind: &str, tooltip: Option<&str>| {
        let Some((channel, tooltip)) = channel.zip(tooltip) else {
            return part;
        };
        let Ok(id) = gpui::interned(&format!("{kind}-{channel}")) else {
            return part;
        };
        g.child(
            part,
            g.cover_button_owned(id, &channel.to_string(), tooltip, 0, clicked),
        )
    };
    if typing.is_none() && icon.is_none() {
        return None;
    }
    // The selected row of the list shows its buttons, so what is drawn goes in front of them.
    let right = match channel {
        Some(channel) if extensions::live_context().channel_id == channel => BUTTONS,
        Some(_) => LIST_EDGE,
        None => EDGE,
    };
    let mut line = g.style(part(g), |style| {
        style.put(style.layout.position, 1u8);
        style.px::<1>(style.layout.inset, 0.0);
        style.px::<1>(style.layout.inset + 8, right);
        style.px::<1>(style.layout.size + 8, ROW_HEIGHT);
    });
    if let Some(typing) = typing {
        let mut typers = part(g);
        for url in &typing.avatars {
            typers = g.child(typers, g.raster_image(url, AVATAR, AVATAR / 2.0));
        }
        for alpha in dot_alphas(now()).into_iter().filter(|_| typing.dots) {
            let dot = g.style(g.div(), |style| {
                style.px::<1>(style.layout.size, DOT);
                style.px::<1>(style.layout.size + 8, DOT);
                style.px::<4>(style.layout.corner_radii, DOT / 2.0);
                style.flex_shrink(0.0);
                style.background([GREY[0], GREY[1], GREY[2], alpha]);
            });
            typers = g.child(typers, dot);
        }
        line = g.child(line, with_tooltip(typers, "typing", typing.tooltip.as_deref()));
    }
    if let Some(icon) = icon {
        let mark = g.child(part(g), g.hover_icon(icon, MARK, GREY, GREY));
        let tooltip = shown.look.as_ref().and_then(|look| look.tooltip.as_deref());
        line = g.child(line, with_tooltip(mark, "look", tooltip));
    }
    Some(line)
}

fn part(g: &Gpui) -> Div {
    g.style(g.flex(g.div()), |style| {
        style.put(style.layout.position, 0u8);
        style.put(style.layout.align_items, 4u8);
        style.px::<2>(style.layout.gap, 3.0);
        style.flex_shrink(0.0);
    })
}

fn remember_view(view: u64) {
    const MOST_VIEWS: usize = 16;
    if view == 0 {
        return;
    }
    let mut views = VIEWS.lock().unwrap_or_else(|error| error.into_inner());
    if !views.contains(&view) {
        if views.len() >= MOST_VIEWS {
            views.remove(0);
        }
        views.push(view);
    }
}

/// # Safety
///
/// `out` holds the element Phoenix built for the row at `row`, during the row's render.
unsafe fn indicate(out: *mut [u64; 4], row: *const u8, app: *mut c_void) -> Option<()> {
    if !ENABLED.load(Ordering::Relaxed) || !gpui::is_ready() || out.is_null() || row.is_null() {
        return None;
    }
    remember_view(Gpui::rendered_view_id(Gpui::main_window() as *mut c_void));
    // SAFETY: the locator followed the id the row names its element with to this offset.
    let channel = unsafe { row.add(*CHANNEL.get()?).cast::<u64>().read_unaligned() };
    let shown = Shown::of(channel)?;
    // SAFETY: the caller's promise.
    if unsafe { (*out)[0] } == 0 {
        return None;
    }
    gpui::render_with_app(app, || {
        let g = Gpui;
        let outer = g.style(g.div(), |style| {
            style.put(style.layout.position, 0u8);
            style.width(1.0);
            if shown.dimmed() {
                style.put(style.layout.opacity, 1u32);
                style.put(style.layout.opacity + 4, DIMMED);
            }
        });
        // SAFETY: the outer div takes over the element, and `out` gets the div instead.
        let mut outer = g.push_any(outer, unsafe { out.read() });
        if let Some(end) = end(&g, &shown, None) {
            outer = g.child(outer, end);
        }
        g.into_any(outer, out.cast());
    });
    Some(())
}

type Row = extern "C-unwind" fn(*mut [u64; 4], *const u8, usize, *mut c_void) -> *mut [u64; 4];

extern "C-unwind" fn row(out: *mut [u64; 4], state: *const u8, window: usize, app: *mut c_void) -> *mut [u64; 4] {
    // SAFETY: set before the entry is patched.
    let original: Row = unsafe { std::mem::transmute(ROW.load(Ordering::Acquire)) };
    let built = original(out, state, window, app);
    // SAFETY: Phoenix just built this row into `out`.
    let _ = std::panic::catch_unwind(|| unsafe { indicate(out, state, app) });
    built
}

fn redraw() {
    let views = VIEWS.lock().unwrap_or_else(|error| error.into_inner()).clone();
    crate::plugin_api::notifications::run_on_app(move |app| {
        for view in views {
            Gpui::notify_view(app, view);
        }
    });
}

/// The row builder and where the state it borrows keeps the channel's id.
fn locate(image: &Image) -> Result<(usize, usize), String> {
    let rows: Vec<usize> = functions_referencing(image, b"sidebar-channel")
        .intersection(&functions_referencing(image, b"ch-name"))
        .copied()
        .collect();
    let [row] = rows[..] else {
        return Err(format!("channel row not unique ({} matches)", rows.len()));
    };
    let channel = channel_offset(image, row)?;
    takes_app(image, row)?;
    Ok((row, channel))
}

/// The builder of the rows in the list itself.
fn locate_list(image: &Image, channel: usize) -> Result<usize, String> {
    let rows: Vec<usize> = functions_referencing(image, b"sidebar-channel")
        .intersection(&functions_referencing(image, b"channel-row"))
        .copied()
        .collect();
    let [row] = rows[..] else {
        return Err(format!("row of the list not unique ({} matches)", rows.len()));
    };
    let (start, end) = image.function_bounds(row).ok_or("row of the list has no bounds")?;
    let id = flow::Value::Offset {
        from: Holder::Argument(0),
        offset: channel as i64,
    };
    flow::walk(image, start, end, |insn, state| match insn.op {
        Op::Load { mem, size: 8, .. } if state.address(mem, 0) == id => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    })
    .ok_or("the row of the list does not read the channel's id from its state")?;
    Ok(row)
}

// The row clones a part of its state onto its stack and takes the id for its name's element from the copy.
fn channel_offset(image: &Image, row: usize) -> Result<usize, String> {
    const REACH: usize = 0x40;
    let (start, end) = image.function_bounds(row).ok_or("channel row has no bounds")?;
    let names = image.find(b"ch-name");
    let mut clones: Vec<(i64, i64)> = Vec::new();
    let mut loads: Vec<(usize, i64)> = Vec::new();
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(_) => {
                let copied = match state.argument(1) {
                    flow::Value::Offset {
                        from: Holder::Argument(1),
                        offset,
                    } => Some(offset),
                    _ => None,
                };
                if let (flow::Value::Stack(to), Some(from)) = (state.argument(0), copied) {
                    clones.push((to, from));
                }
            }
            Op::Load { mem, size: 8, .. } => {
                if let flow::Value::Loaded {
                    from: Holder::Stack,
                    offset,
                    size: 8,
                } = state.load(mem, 0, 8)
                {
                    loads.push((insn.at, offset));
                }
            }
            Op::Address { target, .. } if names.contains(&target) => {
                let near = loads.iter().rev().take_while(|(at, _)| insn.at - at <= REACH);
                for &(_, slot) in near {
                    let clone = clones
                        .iter()
                        .filter(|(to, _)| (0..0x100).contains(&(slot - to)))
                        .max_by_key(|(to, _)| *to);
                    if let Some((to, from)) = clone {
                        found.push(from + slot - to);
                    }
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    found.sort_unstable();
    found.dedup();
    match found[..] {
        [offset] if offset > 0 => Ok(offset as usize),
        _ => Err(format!("channel id of the row unclear ({found:x?})")),
    }
}

// The DM name builder gets the bare App and looks entities up in it. The row has to do the same with its last argument.
fn takes_app(image: &Image, row: usize) -> Result<(), String> {
    const APP: u8 = 3;
    const NAME_APP: u8 = 6;
    let names: Vec<usize> = functions_referencing(image, b"dm-name-tip").into_iter().collect();
    let [name] = names[..] else {
        return Err("DM name builder not unique".to_owned());
    };
    let asked = |function: usize, app: u8| -> Vec<(usize, i64)> {
        let mut asked = Vec::new();
        if let Some((start, end)) = image.function_bounds(function) {
            flow::walk::<()>(image, start, end, |insn, state| {
                if let Op::Call(target) = insn.op
                    && let flow::Value::Offset {
                        from: Holder::Argument(from),
                        offset,
                    } = state.argument(0)
                    && from == app
                    && let Some(callee) = super::called(image, target)
                {
                    asked.push((callee, offset));
                }
                ControlFlow::Continue(())
            });
        }
        asked
    };
    let known = asked(name, NAME_APP);
    asked(row, APP)
        .iter()
        .any(|lookup| known.contains(lookup))
        .then_some(())
        .ok_or_else(|| "the channel row does not take the App last".to_owned())
}

fn looks_are_set() -> bool {
    LOOKS.lock().unwrap_or_else(|error| error.into_inner()).is_some()
}

fn install_list(image: &Image, channel: usize) -> String {
    let installed = locate_list(image, channel).and_then(|target| {
        arguments::forwards(image, target, LIST_ARGUMENTS).map_err(|refusal| refusal.describe("row of the list"))?;
        // SAFETY: the builder returns its element in a register, and the detour forwards all it takes.
        let hook = unsafe { Hook::install(target, list_row as *const () as usize, &LIST_ROW) }?;
        std::mem::forget(hook);
        Ok(target)
    });
    match installed {
        Ok(target) => format!("list rows at {:#x}", target - image.base),
        Err(error) => format!("list rows off ({error})"),
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let (target, channel) = locate(image)?;
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("channel row"))?;
    let _ = CHANNEL.set(channel);
    // SAFETY: the row writes an `AnyElement` to its hidden first argument, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, row as *const () as usize, &ROW) }?;
    std::mem::forget(hook);
    let list = install_list(image, channel);
    natives::register("setChannelTyping", |args| {
        let channel = super::id(&args[0]).ok_or("setChannelTyping: argument 1 is not a Discord id")?;
        {
            let mut typing = TYPING.lock().unwrap_or_else(|error| error.into_inner());
            let typing = typing.get_or_insert_default();
            match Indicator::parse(&args[1]) {
                Some(indicator) => {
                    if typing.len() >= MOST_CHANNELS {
                        typing.clear();
                    }
                    typing.insert(channel, indicator);
                }
                None => {
                    typing.remove(&channel);
                }
            }
        }
        redraw();
        Ok(Value::Null)
    });
    natives::register("watchChannelRows", |args| {
        let watched = args[0] == true;
        ENABLED.store(watched || looks_are_set(), Ordering::Relaxed);
        if !watched {
            *TYPING.lock().unwrap_or_else(|error| error.into_inner()) = None;
        }
        redraw();
        Ok(Value::Null)
    });
    natives::register("setChannelLooks", |args| {
        let looks: HashMap<u64, Look> = args[0]
            .as_object()
            .into_iter()
            .flatten()
            .take(MOST_LOOKS)
            .filter_map(|(id, look)| Some((id.parse().ok()?, Look::parse(look)?)))
            .collect();
        if !looks.is_empty() {
            ENABLED.store(true, Ordering::Relaxed);
        }
        *LOOKS.lock().unwrap_or_else(|error| error.into_inner()) = (!looks.is_empty()).then_some(looks);
        redraw();
        Ok(Value::Null)
    });
    natives::register("redrawChannelRows", |_| {
        redraw();
        Ok(Value::Null)
    });
    Ok(format!(
        "at {:#x}, channel at {channel:#x}, {list}",
        target - image.base
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn locates_the_channel_row() {
        for variable in ["EQUICORD_TEST_PE"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (row, channel) = locate(&image).expect(variable);
            arguments::forwards(&image, row, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("channel row")));
            let mut pins = Pins::open(&image, "chat_channels");
            pins.pin("row", Address(row - image.base));
            pins.pin("channel_offset", Offset(channel));
            let list = locate_list(&image, channel).expect(variable);
            arguments::forwards(&image, list, LIST_ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("row of the list")));
            pins.pin("list_row", Address(list - image.base));
            let icons = gpui::locate::icon_names(&image, "icons/Settings.svg").expect(variable);
            for icon in ["icons/Lock.svg", "icons/EyeSlash.svg"] {
                assert!(icons.iter().any(|(name, _)| name == icon), "{variable}: no {icon}");
            }
        }
    }

    #[test]
    fn an_indicator_needs_dots_or_avatars_from_discord() {
        let avatar = "https://cdn.discordapp.com/embed/avatars/0.png";
        assert_eq!(
            Indicator::parse(&json!({ "avatars": ["https://example.com/a.png"], "dots": false })),
            None
        );
        assert_eq!(Indicator::parse(&Value::Null), None);
        let shown = Indicator::parse(&json!({ "avatars": [avatar, avatar, avatar, avatar], "dots": true })).unwrap();
        assert_eq!((shown.avatars.len(), shown.dots), (MOST_AVATARS, true));
    }

    #[test]
    fn the_dots_light_up_one_after_another() {
        let [first, second, third] = dot_alphas(700);
        assert!(first > second && second > third);
        assert!(
            dot_alphas(0)
                .iter()
                .chain(&dot_alphas(1399))
                .all(|alpha| (0.3..=1.0).contains(alpha))
        );
    }
}
