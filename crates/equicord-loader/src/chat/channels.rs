//! Who types in a channel, on its row in the channel list. Phoenix builds a row with one function that borrows the
//! row's state and hands back a GPUI element, which goes under the indicator here.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::components::gpui::{self, Div, Gpui};
use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

const ARGUMENTS: usize = 4;
const MOST_CHANNELS: usize = 1000;
const MOST_AVATARS: usize = 3;
const ROW_HEIGHT: f32 = 34.0;
const AVATAR: f32 = 16.0;
const DOT: f32 = 5.0;

static ROW: AtomicUsize = AtomicUsize::new(0);
static CHANNEL: OnceLock<usize> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static TYPING: Mutex<Option<HashMap<u64, Indicator>>> = Mutex::new(None);
/// The views whose render built a row.
static VIEWS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, PartialEq)]
struct Indicator {
    avatars: Vec<String>,
    dots: bool,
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
        (dots || !avatars.is_empty()).then_some(Indicator { avatars, dots })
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

fn draw(g: &Gpui, indicator: &Indicator) -> Div {
    let mut line = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.position, 1u8);
        style.px::<1>(style.layout.inset, 0.0);
        style.px::<1>(style.layout.inset + 8, 8.0);
        style.px::<1>(style.layout.size + 8, ROW_HEIGHT);
        style.put(style.layout.align_items, 4u8);
        style.px::<2>(style.layout.gap, 3.0);
    });
    for url in &indicator.avatars {
        line = g.child(line, g.raster_image(url, AVATAR, AVATAR / 2.0));
    }
    if indicator.dots {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        for alpha in dot_alphas(ms) {
            let dot = g.style(g.div(), |style| {
                style.px::<1>(style.layout.size, DOT);
                style.px::<1>(style.layout.size + 8, DOT);
                style.px::<4>(style.layout.corner_radii, DOT / 2.0);
                style.flex_shrink(0.0);
                style.background([0.6, 0.06, 0.88, alpha]);
            });
            line = g.child(line, dot);
        }
    }
    line
}

/// # Safety
///
/// `out` holds the element Phoenix built for the row at `row`, during the row's render.
unsafe fn indicate(out: *mut [u64; 4], row: *const u8, app: *mut c_void) -> Option<()> {
    if !ENABLED.load(Ordering::Relaxed) || !gpui::is_ready() || out.is_null() || row.is_null() {
        return None;
    }
    let view = Gpui::rendered_view_id(Gpui::main_window() as *mut c_void);
    if view != 0 {
        const MOST_VIEWS: usize = 4;
        let mut views = VIEWS.lock().unwrap_or_else(|error| error.into_inner());
        if !views.contains(&view) {
            if views.len() >= MOST_VIEWS {
                views.remove(0);
            }
            views.push(view);
        }
    }
    // SAFETY: the locator followed the id the row names its element with to this offset.
    let channel = unsafe { row.add(*CHANNEL.get()?).cast::<u64>().read_unaligned() };
    let indicator = {
        let typing = TYPING.lock().unwrap_or_else(|error| error.into_inner());
        typing.as_ref()?.get(&channel)?.clone()
    };
    // SAFETY: the caller's promise.
    if unsafe { (*out)[0] } == 0 {
        return None;
    }
    gpui::render_with_app(app, || {
        let g = Gpui;
        let outer = g.style(g.div(), |style| {
            style.put(style.layout.position, 0u8);
            style.width(1.0);
        });
        // SAFETY: the outer div takes over the element, and `out` gets the div instead.
        let outer = g.push_any(outer, unsafe { out.read() });
        g.into_any(g.child(outer, draw(&g, &indicator)), out.cast());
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

pub(super) fn install(image: &Image) -> Result<String, String> {
    let (target, channel) = locate(image)?;
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("channel row"))?;
    let _ = CHANNEL.set(channel);
    // SAFETY: the row writes an `AnyElement` to its hidden first argument, and the detour forwards all it takes.
    let hook = unsafe { Hook::install(target, row as *const () as usize, &ROW) }?;
    std::mem::forget(hook);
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
        ENABLED.store(args[0] == true, Ordering::Relaxed);
        if args[0] != true {
            *TYPING.lock().unwrap_or_else(|error| error.into_inner()) = None;
        }
        redraw();
        Ok(Value::Null)
    });
    natives::register("redrawChannelRows", |_| {
        redraw();
        Ok(Value::Null)
    });
    Ok(format!("at {:#x}, channel at {channel:#x}", target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};
    use serde_json::json;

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
