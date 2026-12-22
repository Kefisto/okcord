//! The message a row is rendering, read out of the message the row holds. The field offsets come from Phoenix's own
//! serializer of a message, which names every field it writes.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::ops::ControlFlow;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::plugin_api::extensions::is_snowflake;
use crate::plugins::natives;
use crate::utils::flow::{self, Holder, Root, Value};
use crate::utils::image::{Image, Survivors, choose};
use crate::utils::ops::{Op, Reg};
use crate::utils::sys::is_plausible_ptr;

/// The strong and weak counts in front of an `Rc`'s value.
const RC: usize = 16;
const MOST_MESSAGES: usize = 4096;

static LAYOUT: OnceLock<Layout> = OnceLock::new();
static SEEN: Mutex<Option<HashMap<u64, (Row, Instant)>>> = Mutex::new(None);

thread_local! {
    static RENDERING: Cell<Option<Row>> = const { Cell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub id: usize,
    pub channel: usize,
    pub guild: usize,
    /// An `Rc<User>`.
    pub author: usize,
    /// The user's id in that `Rc`, counts included.
    pub user: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub message: u64,
    pub channel: u64,
    /// 0 in a direct message.
    pub guild: u64,
    pub author: u64,
}

/// Where a struct keeps the fields that `function`, its serde serializer or its derived `Debug`, writes by name.
pub(super) fn named_fields(image: &Image, function: usize) -> BTreeMap<String, usize> {
    const LONGEST_KEY: u64 = 40;
    let mut holders: Vec<(Holder, BTreeMap<String, usize>)> = Vec::new();
    let Some((start, end)) = image.function_bounds(function) else {
        return BTreeMap::new();
    };
    flow::walk::<()>(image, start, end, |insn, state| {
        let Op::Call(_) = insn.op else {
            return ControlFlow::Continue(());
        };
        let (Value::Address(text), Value::Constant(len @ 1..=LONGEST_KEY)) = (state.argument(1), state.argument(2))
        else {
            return ControlFlow::Continue(());
        };
        // The struct is the function's own argument, or what that points to.
        let (holder, offset) = match state.argument(3) {
            Value::Argument(n) => (Holder::Argument(n), 0),
            Value::Loaded {
                from: Holder::Argument(n),
                offset,
                size: 8,
            } => {
                let from = Root::Argument(n);
                (Holder::Loaded { from, offset }, 0)
            }
            Value::Offset { from, offset } => (from, offset as usize),
            _ => return ControlFlow::Continue(()),
        };
        if let Some(key) = image.read(text, len as usize)
            && key.iter().all(|byte| byte.is_ascii_lowercase() || *byte == b'_')
        {
            let key = String::from_utf8_lossy(key).into_owned();
            match holders.iter_mut().find(|(known, _)| *known == holder) {
                Some((_, fields)) => _ = fields.insert(key, offset),
                None => holders.push((holder, BTreeMap::from([(key, offset)]))),
            }
        }
        ControlFlow::Continue(())
    });
    holders
        .into_iter()
        .map(|(_, fields)| fields)
        .max_by_key(BTreeMap::len)
        .unwrap_or_default()
}

pub(super) fn locate(image: &Image) -> Result<Layout, String> {
    let serializers = crate::patches::locate::functions_referencing(image, b"mention_everyone");
    let [id, channel, guild, author] = choose(serializers, Survivors::Agree, |function| {
        let fields = named_fields(image, function);
        let at = |name: &str| fields.get(name).copied().ok_or_else(|| format!("no {name}"));
        // Other payloads mention everyone too, only a message has all of these.
        at("mention_roles")?;
        at("sticker_items")?;
        Ok([at("id")?, at("channel_id")?, at("guild_id")?, at("author")?])
    })
    .named("message serializer")?;
    let runner = super::pane::runner(image)?;
    let user = author_id(image, runner, author)?;
    Ok(Layout {
        id,
        channel,
        guild,
        author,
        user,
    })
}

// A reply asks whether the message is your own, so the reply command reads the author's id out of the message.
fn author_id(image: &Image, runner: usize, author: usize) -> Result<usize, String> {
    let (start, end) = image.function_bounds(runner).ok_or("message command has no bounds")?;
    let mut user: Option<Reg> = None;
    flow::walk(image, start, end, |insn, _| {
        if let Op::Load { dst, mem, size: 8, .. } = insn.op {
            if mem.base == user && user.is_some() {
                return ControlFlow::Break(mem.accessed() as usize);
            }
            if mem.accessed() == author as i64 {
                user = Some(dst);
                return ControlFlow::Continue(());
            }
        }
        if user.is_some_and(|user| insn.writes & user.bit() != 0) {
            user = None;
        }
        ControlFlow::Continue(())
    })
    .filter(|&user| (RC..0x400).contains(&user))
    .ok_or_else(|| "the reply command does not read the author's id".to_owned())
}

/// # Safety
///
/// `message` is the `Rc<Message>` allocation of a live row.
pub(crate) unsafe fn enter_row(message: *const u8) {
    let row = LAYOUT.get().and_then(|layout| {
        // SAFETY: the caller's promise, and the offsets are the ones Phoenix's own serializer reads.
        unsafe { read(message.add(RC), layout) }
    });
    if let Some(row) = row {
        let mut seen = SEEN.lock().unwrap_or_else(|error| error.into_inner());
        let seen = seen.get_or_insert_default();
        if seen.len() >= MOST_MESSAGES {
            seen.clear();
        }
        seen.insert(row.message, (row, Instant::now()));
    }
    RENDERING.set(row);
}

pub(super) fn layout() -> Option<&'static Layout> {
    LAYOUT.get()
}

/// # Safety
///
/// `message` is a live message, without the counts of an `Rc`.
pub(super) unsafe fn of(message: *const u8) -> Option<Row> {
    // SAFETY: the caller's promise.
    unsafe { read(message, LAYOUT.get()?) }
}

pub(crate) fn leave_row() {
    RENDERING.set(None);
}

pub(super) fn rendering() -> Option<Row> {
    RENDERING.get()
}

/// A message some row showed.
pub(super) fn seen(message: u64) -> Option<Row> {
    last_drawn(message).map(|(row, _)| row)
}

fn last_drawn(message: u64) -> Option<(Row, Instant)> {
    SEEN.lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()?
        .get(&message)
        .copied()
}

unsafe fn read(message: *const u8, layout: &Layout) -> Option<Row> {
    // SAFETY: `enter_row` was handed a live message, and the author's Rc lives as long as the message.
    let word = |at: *const u8| unsafe { at.cast::<u64>().read_unaligned() };
    unsafe {
        let author = word(message.add(layout.author)) as usize;
        if !is_plausible_ptr(author) {
            return None;
        }
        let row = Row {
            message: word(message.add(layout.id)),
            channel: word(message.add(layout.channel)),
            guild: if word(message.add(layout.guild)) == 1 {
                word(message.add(layout.guild + 8))
            } else {
                0
            },
            author: word((author as *const u8).add(layout.user)),
        };
        [row.message, row.channel, row.author]
            .into_iter()
            .all(is_snowflake)
            .then_some(row)
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let layout = locate(image)?;
    let _ = LAYOUT.set(layout);
    natives::register("drawnWithin", |args| {
        let message = super::id(&args[0]).ok_or("drawnWithin: argument 1 is not a Discord id")?;
        let within = Duration::from_millis(args[1].as_u64().unwrap_or(0));
        Ok(last_drawn(message).is_some_and(|(_, at)| at.elapsed() <= within).into())
    });
    Ok(format!("author at {:#x}, its id at {:#x}", layout.author, layout.user))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Offset, Pins};

    #[test]
    fn locates_the_fields_of_a_message() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let layout = locate(&image).expect(variable);
            assert_eq!(layout.channel, layout.id + 8, "{variable}");
            let mut pins = Pins::open(&image, "chat_row");
            pins.pin("id_offset", Offset(layout.id));
            pins.pin("guild_offset", Offset(layout.guild));
            pins.pin("author_offset", Offset(layout.author));
            pins.pin("user_offset", Offset(layout.user));
        }
    }

    #[test]
    fn a_message_without_a_guild_or_with_a_broken_author_is_told_apart() {
        let layout = Layout {
            id: 0,
            channel: 8,
            guild: 16,
            author: 32,
            user: 24,
        };
        let user = [1u64, 1, 0, 848339671629299742];
        let mut message = [1510000000000000001u64, 1510000000000000002, 0, 0, user.as_ptr() as u64];
        // SAFETY: both arrays are laid out as `layout` says.
        let read = |message: &[u64; 5]| unsafe { super::read(message.as_ptr().cast(), &layout) };
        assert_eq!(
            read(&message),
            Some(Row {
                message: 1510000000000000001,
                channel: 1510000000000000002,
                guild: 0,
                author: 848339671629299742,
            })
        );
        message[2] = 1;
        message[3] = 1510000000000000003;
        assert_eq!(read(&message).unwrap().guild, 1510000000000000003);
        message[4] = 0;
        assert_eq!(read(&message), None);
    }
}
