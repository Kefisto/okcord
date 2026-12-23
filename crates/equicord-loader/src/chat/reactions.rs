//! The avatars of who reacted, inside Phoenix's reaction buttons. A button is a view of its own whose render closure
//! hands one function the message, itself and the parts to draw. That call is replaced to learn which reaction is
//! being built, and the function that lays out the emoji and the count gets the avatars added behind them.
//!
//! Both functions were found by PhoeCord (GPL-3.0-or-later).

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

use crate::api::SharedString;
use crate::components::gpui::{self, Gpui};
use crate::patches::better_activities::{self, Child};
use crate::patches::locate::functions_referencing;
use crate::plugin_api::message_decorations;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::{Hook, replace_direct_call};
use crate::utils::image::{Callees, Image, Survivors, choose};
use crate::utils::ops::{Op, Operand};

const ARC_TAG: i64 = 0x19;
/// From the element key in the closure to the message's id.
const KEY_TO_MESSAGE: i64 = 0x68;
const MOST_KEY: usize = 256;
const MOST_REACTIONS: usize = 2048;
const MOST_AVATARS: usize = 5;
const MOST_NAMES: usize = 20;
const PLACES: [&str; MOST_AVATARS] = ["reactor-0", "reactor-1", "reactor-2", "reactor-3", "reactor-4"];
const AVATAR: f32 = 16.0;
const FONT_SIZE: f32 = 11.0;
const MUTED: [f32; 4] = [0.61, 0.05, 0.62, 1.0];

static BUTTON: AtomicUsize = AtomicUsize::new(0);
static CONTENTS: AtomicUsize = AtomicUsize::new(0);
static KEY: OnceLock<usize> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static SHOWN: Mutex<Option<HashMap<Reaction, Shown>>> = Mutex::new(None);

thread_local! {
    static BUILDING: Cell<Option<Reaction>> = const { Cell::new(None) };
}

/// Which button. The emoji is its id, or its text for one that is not custom.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Reaction {
    message: u64,
    emoji: String,
    burst: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Reactor {
    user: u64,
    avatar: String,
    /// What a hover shows, empty for nothing.
    name: String,
}

#[derive(Default)]
struct Shown {
    reactors: Vec<Reactor>,
    /// A click on one opens the user in place of reacting.
    clickable: bool,
    more: usize,
    /// The names of those that have no avatar.
    others: String,
    /// The views that drew the button, to draw again when the avatars arrive.
    views: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Targets {
    /// The call of `button` in the closure of the chat's reaction bar.
    site: usize,
    button: usize,
    contents: usize,
    key: usize,
}

impl Reaction {
    // `reaction-<message>-<emoji>-n`, or `-b` for the super reactions.
    fn parse(key: &str, message: u64) -> Option<Reaction> {
        let rest = key.strip_prefix("reaction-")?;
        let (id, rest) = rest.split_once('-')?;
        let (emoji, kind) = rest.rsplit_once('-')?;
        (id.parse() == Ok(message) && !emoji.is_empty() && matches!(kind, "n" | "b")).then(|| Reaction {
            message,
            emoji: emoji.to_owned(),
            burst: kind == "b",
        })
    }
}

fn shown<R>(read: impl FnOnce(&mut HashMap<Reaction, Shown>) -> R) -> R {
    read(
        SHOWN
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_or_insert_default(),
    )
}

/// The button's reaction, asked for when it was not seen before.
unsafe fn seen(message: u64, closure: usize) -> Option<Reaction> {
    if !ENABLED.load(Ordering::Relaxed) || !crate::plugin_api::extensions::is_snowflake(message) {
        return None;
    }
    // SAFETY: the locator saw this closure compare the tag of a string here and clone it.
    let key = unsafe { SharedString::bytes_at((closure + *KEY.get()?) as *const u8, MOST_KEY) }.ok()?;
    let reaction = Reaction::parse(std::str::from_utf8(key).ok()?, message)?;
    let view = Gpui::rendered_view_id(Gpui::main_window() as *mut _);
    let new = shown(|shown| {
        if shown.len() >= MOST_REACTIONS && !shown.contains_key(&reaction) {
            shown.clear();
        }
        let mut new = false;
        let entry = shown.entry(reaction.clone()).or_insert_with(|| {
            new = true;
            Shown::default()
        });
        if view != 0 && !entry.views.contains(&view) {
            const MOST_VIEWS: usize = 4;
            if entry.views.len() >= MOST_VIEWS {
                entry.views.remove(0);
            }
            entry.views.push(view);
        }
        new
    });
    if new {
        let channel = super::row::seen(message).map(|row| row.channel);
        crate::bridge::dispatch_event(
            "equicord:reaction-shown",
            json!({
                "channelId": channel.map(|channel| channel.to_string()),
                "messageId": message.to_string(),
                "emoji": reaction.emoji,
                "burst": reaction.burst,
            }),
        );
    }
    Some(reaction)
}

type Button = extern "C-unwind" fn(u64, usize, usize) -> usize;

extern "C-unwind" fn button(message: u64, closure: usize, parts: usize) -> usize {
    // SAFETY: only the call the locator matched comes here, with its message and its closure.
    let reaction = std::panic::catch_unwind(|| unsafe { seen(message, closure) }).unwrap_or_default();
    let outer = BUILDING.replace(reaction);
    // SAFETY: set before the call is replaced.
    let original: Button = unsafe { std::mem::transmute(BUTTON.load(Ordering::Acquire)) };
    let node = original(message, closure, parts);
    BUILDING.set(outer);
    node
}

type Contents = extern "C-unwind" fn(usize, usize) -> usize;

extern "C-unwind" fn contents(row: usize, parts: usize) -> usize {
    // SAFETY: set before the entry is patched.
    let original: Contents = unsafe { std::mem::transmute(CONTENTS.load(Ordering::Acquire)) };
    let row = original(row, parts);
    let Some(reaction) = BUILDING.take() else { return row };
    let (reactors, clickable, more, others) = shown(|shown| {
        let shown = shown.get(&reaction)?;
        Some((
            shown.reactors.clone(),
            shown.clickable,
            shown.more,
            shown.others.clone(),
        ))
    })
    .unwrap_or_default();
    if row == 0 || reactors.is_empty() {
        return row;
    }
    if message_decorations::hosts_views() {
        let message = reaction.message;
        return message_decorations::append_drawn(
            row,
            Box::new(move |g| draw(g, message, &reactors, clickable, more, &others)),
        );
    }
    let Some(native) = better_activities::native() else {
        return row;
    };
    // SAFETY: the row is an owned element, which takes over the new line and is handed back.
    unsafe {
        let scale = native.scale();
        let mut line = native.styled(native.line(2.0), |style| {
            style.px::<1>(style.layout.padding + 24, 6.0);
            style.flex_shrink(0.0);
        });
        for reactor in &reactors {
            line = native.push_picture(line, SharedString::owned(&reactor.avatar), AVATAR * scale);
        }
        if more > 0 {
            let text = native.styled(native.line(0.0), |style| {
                style.px::<1>(style.layout.font_size, FONT_SIZE);
            });
            let text = native.push(text, &Child::text(SharedString::owned(&format!("+{more}"))));
            line = native.push_element(line, text);
        }
        native.push_element(row, line)
    }
}

fn draw(g: &Gpui, message: u64, reactors: &[Reactor], clickable: bool, more: usize, others: &str) -> gpui::Div {
    let mut line = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.align_items, 4u8);
        style.px::<2>(style.layout.gap, 2.0);
        style.px::<1>(style.layout.padding + 24, 6.0);
        style.flex_shrink(0.0);
    });
    // The button behind a tooltip can take the click, so it opens the user itself, and there is none where the click is
    // to react.
    for (reactor, place) in reactors.iter().zip(PLACES) {
        let avatar = g.rounded_image(&reactor.avatar, AVATAR);
        let ids = [message, reactor.user];
        let avatar = match (clickable, reactor.name.as_str()) {
            (false, _) => avatar,
            (true, "") => g.attach_kept_click_ids(avatar, ids, |ids, _| clicked(ids)),
            (true, name) => {
                let arg = ids.map(|id| id.to_string()).join(":");
                g.child(avatar, g.cover_button_owned(place, &arg, name, 0, opened))
            }
        };
        line = g.child(line, avatar);
    }
    if more > 0 {
        let mut number = g.child(g.div(), g.text(&format!("+{more}"), FONT_SIZE, 500.0, MUTED));
        if clickable && !others.is_empty() {
            number = g.child(number, g.cover_button_owned("reactor-more", "", others, 0, |_| {}));
        }
        line = g.child(line, number);
    }
    // As in Vencord, no click in here reacts.
    match clickable {
        true => g.attach_kept_click_ids(line, [0; 2], |_, _| {}),
        false => line,
    }
}

fn opened(ids: &str) {
    if let Some((Ok(message), Ok(user))) = ids.split_once(':').map(|(a, b)| (a.parse(), b.parse())) {
        clicked([message, user]);
    }
}

fn clicked([message, user]: [u64; 2]) {
    crate::bridge::dispatch_event(
        "equicord:reactor-click",
        json!({ "messageId": message.to_string(), "userId": user.to_string() }),
    );
}

fn redraw(views: Vec<u64>) {
    crate::plugin_api::notifications::run_on_app(move |app| {
        for view in views {
            Gpui::notify_view(app, view);
        }
    });
}

fn names(reactors: &[Reactor]) -> String {
    let mut names: Vec<&str> = reactors.iter().map(|reactor| reactor.name.as_str()).collect();
    names.retain(|name| !name.is_empty());
    if names.len() > MOST_NAMES {
        names.truncate(MOST_NAMES);
        names.push("...");
    }
    names.join(", ")
}

fn set_reactors(args: &Value) -> Result<Value, String> {
    let reaction = Reaction {
        message: super::id(&args[0]).ok_or("setReactors: argument 1 is not a Discord id")?,
        emoji: args[1]
            .as_str()
            .ok_or("setReactors: argument 2 is not an emoji")?
            .to_owned(),
        burst: args[2] == true,
    };
    let reactors: Vec<Reactor> = args[3]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|reactor| {
            Some(Reactor {
                user: super::id(&reactor["id"])?,
                avatar: reactor["avatar"]
                    .as_str()
                    .filter(|url| url.starts_with("https://cdn.discordapp.com/"))?
                    .to_owned(),
                name: reactor["name"].as_str().unwrap_or_default().to_owned(),
            })
        })
        .collect();
    let views = shown(|shown| {
        let entry = shown.get_mut(&reaction)?;
        entry.more = reactors.len().saturating_sub(MOST_AVATARS);
        entry.others = names(reactors.get(MOST_AVATARS..).unwrap_or_default());
        entry.reactors = reactors;
        entry.reactors.truncate(MOST_AVATARS);
        entry.clickable = args[4] == true;
        Some(entry.views.clone())
    });
    let known = views.is_some();
    redraw(views.unwrap_or_default());
    Ok(Value::Bool(known))
}

fn locate(image: &Image) -> Result<Targets, String> {
    let summaries: Vec<usize> = functions_referencing(image, b"reaction-emoji")
        .intersection(&functions_referencing(image, b"burst"))
        .copied()
        .collect();
    let [summary] = summaries[..] else {
        return Err(format!("reaction summary not unique ({} matches)", summaries.len()));
    };
    let shared = image.callees(summary, Callees::CALLS);
    let two_callers = |callee: usize| {
        let mut callers: Vec<usize> = image
            .callers(callee)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        callers.sort_unstable();
        callers.dedup();
        match callers[..] {
            [a, b] if a == summary => Some(b),
            [a, b] if b == summary => Some(a),
            _ => None,
        }
    };
    let mut buttons: Vec<usize> = shared.into_iter().filter_map(two_callers).collect();
    buttons.sort_unstable();
    buttons.dedup();
    let sites = buttons.into_iter().flat_map(|button| {
        image
            .callers(button)
            .into_iter()
            .map(move |site| (site, button))
            .collect::<Vec<_>>()
    });
    let (site, button, key) = choose(sites, Survivors::One, |(site, button)| {
        key_at(image, site, button).map(|key| (site, button, key))
    })
    .named("reaction button call")?;
    let contents = choose(image.callees(button, Callees::CALLS), Survivors::One, |callee| {
        lays_out(image, callee, button)
    })
    .named("reaction button contents")?;
    Ok(Targets {
        site,
        button,
        contents,
        key,
    })
}

// The closure passes the message's id from itself and clones the element's key, which sits right before it.
fn key_at(image: &Image, site: usize, button: usize) -> Result<usize, String> {
    let (start, end) = image.function_bounds(site).ok_or("no bounds")?;
    let mut tags = Vec::new();
    let mut message = None;
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Compare {
            lhs: Operand::Mem(mem),
            rhs: Operand::Imm(ARC_TAG),
        } = insn.op
            && let flow::Value::Offset {
                from: Holder::Argument(1),
                offset,
            } = state.address(mem, 0)
        {
            tags.push(offset);
        }
        if insn.at == site
            && matches!(insn.op, Op::Call(target) if super::called(image, target) == Some(button))
            && state.argument(1) == flow::Value::Argument(1)
            && let flow::Value::Loaded {
                from: Holder::Argument(1),
                offset,
                size: 8,
            } = state.argument(0)
        {
            message = Some(offset);
        }
        ControlFlow::Continue(())
    });
    let key = message.ok_or("it passes no message of its own")? - KEY_TO_MESSAGE;
    if !tags.contains(&key) {
        return Err(format!("no string {KEY_TO_MESSAGE:#x} before the message"));
    }
    Ok(key as usize)
}

// `contents(row, &parts) -> row` is called by the button alone and adds the parts to the row it was given.
fn lays_out(image: &Image, callee: usize, button: usize) -> Result<usize, String> {
    let callers = image.callers(callee);
    if !matches!(callers[..], [site] if image.function_start(site) == Some(button)) {
        return Err("called from elsewhere".to_owned());
    }
    let mut pushed: HashMap<usize, usize> = HashMap::new();
    for (_, target) in image
        .function_bounds(callee)
        .map(|(start, end)| image.branches(start, end, Callees::CALLS))
        .unwrap_or_default()
    {
        *pushed.entry(target).or_default() += 1;
    }
    // The emoji and the count, or the two halves of a flip between counts, all go through one call.
    let most = pushed.values().copied().max().unwrap_or(0);
    if most < 4 || arguments::forwards(image, callee, 2).is_err() {
        return Err(format!("it repeats a call {most} times"));
    }
    Ok(callee)
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let targets = locate(image)?;
    arguments::forwards(image, targets.button, 3).map_err(|refusal| refusal.describe("reaction button"))?;
    if better_activities::native().is_none() {
        return Err("element builders not found".to_owned());
    }
    let _ = KEY.set(targets.key);
    // SAFETY: it takes the row and the parts and returns the row, checked by the locator.
    let hook = unsafe { Hook::install(targets.contents, contents as *const () as usize, &CONTENTS) }?;
    std::mem::forget(hook);
    replace_direct_call(
        image,
        targets.site,
        targets.button,
        button as *const () as usize,
        || {
            BUTTON.store(targets.button, Ordering::Release);
            Ok(())
        },
    )?;
    natives::register("watchReactions", |args| {
        ENABLED.store(args[0] == true, Ordering::Relaxed);
        let views = shown(|shown| shown.drain().flat_map(|(_, shown)| shown.views).collect());
        redraw(views);
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    natives::register("setReactors", set_reactors);
    Ok(format!(
        "at {:#x} and {:#x}",
        targets.button - image.base,
        targets.contents - image.base
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins};

    #[test]
    fn the_names_behind_the_number_end_somewhere() {
        let reactor = |name: &str| Reactor {
            user: 1,
            avatar: String::new(),
            name: name.to_owned(),
        };
        assert_eq!(names(&[]), "");
        assert_eq!(names(&[reactor("a"), reactor(""), reactor("b")]), "a, b");
        let many = names(&vec![reactor("a"); MOST_NAMES + 1]);
        assert_eq!(many.matches('a').count(), MOST_NAMES);
        assert!(many.ends_with(", ..."));
    }

    #[test]
    fn locates_the_reaction_button() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let targets = locate(&image).expect(variable);
            arguments::forwards(&image, targets.button, 3)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("reaction button")));
            let mut pins = Pins::open(&image, "chat_reactions");
            pins.pin("site", Address(targets.site - image.base));
            pins.pin("button", Address(targets.button - image.base));
            pins.pin("contents", Address(targets.contents - image.base));
            pins.pin("key_offset", Offset(targets.key));
        }
    }

    #[test]
    fn a_key_names_one_reaction_of_its_message() {
        let message = 1510000000000000001;
        let parse = |key: &str| Reaction::parse(key, message);
        let custom = parse("reaction-1510000000000000001-1510000000000000009-n").unwrap();
        assert_eq!((custom.emoji.as_str(), custom.burst), ("1510000000000000009", false));
        assert_eq!(
            parse("reaction-1510000000000000001-👍-b").map(|found| found.burst),
            Some(true)
        );
        for wrong in [
            "reaction-1510000000000000002-👍-n",
            "reaction-1510000000000000001-👍",
            "reaction-1510000000000000001--n",
            "reaction-count-1510000000000000001-👍-n",
        ] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }
}
