//! The emoji the message box suggests after a colon. The search hands its matches to one step that turns them into
//! suggestions, a `vec::IntoIter` it empties. Matches are sorted and taken out there, so everything Phoenix makes of
//! them, the list, its sections and the selected row, comes from what is left.
//!
//! The collect step was found by PhoeCord (GPL-3.0-or-later).

use std::collections::{BTreeSet, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

use serde_json::Value;

use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{self, Op, Operand, Reg};
use crate::utils::sys::is_plausible_ptr;

const ARGUMENTS: usize = 2;
const MOST_MATCHES: usize = 4096;
const MOST_NAME: usize = 256;
/// Where a match keeps its name and the characters of an emoji that is not custom, each a `String`.
const NAME: usize = 0x10;
const SURROGATES: usize = 0x70;

static COLLECT: AtomicUsize = AtomicUsize::new(0);
static LAYOUT: OnceLock<Layout> = OnceLock::new();
static RULES: RwLock<Rules> = RwLock::new(Rules {
    servers: Servers::All,
    favorites: None,
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    collect: usize,
    /// Drops what an iterator still holds.
    drop: usize,
    stride: usize,
    kind: usize,
    emoji: u8,
}

/// A `vec::IntoIter` of matches.
#[repr(C)]
struct Matches {
    buffer: usize,
    next: usize,
    capacity: usize,
    end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Servers {
    All,
    None,
    Current,
}

struct Rules {
    servers: Servers,
    /// The ids of custom emoji and the names or characters of the others.
    favorites: Option<HashSet<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Match {
    emoji: bool,
    id: Option<u64>,
    names: Vec<String>,
}

impl Rules {
    /// The matches in the order to show them, by index, and how many of them to show. The rest follow.
    fn order(&self, matches: &[Match], current: &HashSet<u64>) -> (Vec<usize>, usize) {
        let shown = |found: &Match| match (self.servers, found.id) {
            (_, None) | (Servers::All, _) => true,
            (Servers::None, Some(_)) => false,
            (Servers::Current, Some(id)) => current.contains(&id),
        };
        let favorite = |found: &Match| {
            self.favorites.as_ref().is_some_and(|favorites| match found.id {
                Some(id) => favorites.contains(&id.to_string()),
                None => found.names.iter().any(|name| favorites.contains(name)),
            })
        };
        let (mut kept, hidden): (Vec<usize>, Vec<usize>) =
            (0..matches.len()).partition(|&at| !matches[at].emoji || shown(&matches[at]));
        // Only emoji move, so a section of something else keeps its place.
        let slots: Vec<usize> = (0..kept.len()).filter(|&at| matches[kept[at]].emoji).collect();
        let mut emoji: Vec<usize> = slots.iter().map(|&at| kept[at]).collect();
        emoji.sort_by_key(|&at| !favorite(&matches[at]));
        for (slot, at) in slots.into_iter().zip(emoji) {
            kept[slot] = at;
        }
        let count = kept.len();
        kept.extend(hidden);
        (kept, count)
    }

    fn changes(&self) -> bool {
        self.servers != Servers::All || self.favorites.is_some()
    }
}

/// # Safety
///
/// `at` is a live match of the layout.
unsafe fn read(at: *const u8, layout: &Layout) -> Match {
    // SAFETY: the caller's promise. The words lie within the stride, which `locate` checked.
    let text = |offset: usize| unsafe {
        let [capacity, pointer, len] = at.add(offset).cast::<[usize; 3]>().read_unaligned();
        (capacity as isize >= 0 && pointer > 0x10000 && len <= MOST_NAME)
            .then(|| std::slice::from_raw_parts(pointer as *const u8, len))
            .map(|text| String::from_utf8_lossy(text).into_owned())
    };
    // SAFETY: as above.
    unsafe {
        if at.add(layout.kind).read() != layout.emoji {
            return Match::default();
        }
        let [tag, id] = at.cast::<[u64; 2]>().read_unaligned();
        Match {
            emoji: true,
            id: (tag & 1 == 1).then_some(id),
            names: [text(NAME), text(SURROGATES)].into_iter().flatten().collect(),
        }
    }
}

fn server_emojis() -> HashSet<u64> {
    let guild = crate::plugin_api::extensions::live_context().guild_id;
    crate::api::state::query("guild", &guild.to_string(), "")["emojis"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|emoji| super::id(&emoji["id"]))
        .collect()
}

/// Sorts the matches in place and shortens the iterator to those shown. Gives back the ones taken out, which the
/// caller has to drop.
///
/// # Safety
///
/// `matches` is the iterator Phoenix hands the collect step.
unsafe fn arrange(matches: *mut Matches, layout: &Layout) -> Option<Matches> {
    let rules = RULES.read().unwrap_or_else(|error| error.into_inner());
    if !rules.changes() || !is_plausible_ptr(matches as usize) {
        return None;
    }
    // SAFETY: the caller's promise.
    let iterator = unsafe { &mut *matches };
    let bytes = iterator.end.checked_sub(iterator.next)?;
    let count = bytes / layout.stride;
    if bytes % layout.stride != 0 || !(1..=MOST_MATCHES).contains(&count) || !is_plausible_ptr(iterator.next) {
        return None;
    }
    let first = iterator.next as *mut u8;
    // SAFETY: the iterator owns `count` matches from `first`.
    let found: Vec<Match> = (0..count)
        .map(|at| unsafe { read(first.add(at * layout.stride), layout) })
        .collect();
    let current = match rules.servers {
        Servers::Current => server_emojis(),
        _ => HashSet::new(),
    };
    let (order, kept) = rules.order(&found, &current);
    if order.iter().enumerate().any(|(at, &from)| at != from) {
        // SAFETY: the matches move as bytes, each to one place, so every one is still owned once.
        unsafe {
            let copy = std::slice::from_raw_parts(first, bytes).to_vec();
            for (at, from) in order.into_iter().enumerate() {
                first
                    .add(at * layout.stride)
                    .copy_from_nonoverlapping(copy.as_ptr().add(from * layout.stride), layout.stride);
            }
        }
    }
    let end = std::mem::replace(&mut iterator.end, iterator.next + kept * layout.stride);
    (kept < count).then_some(Matches {
        buffer: 8,
        next: iterator.end,
        capacity: 0,
        end,
    })
}

type Collect = extern "C-unwind" fn(usize, *mut Matches) -> usize;

extern "C-unwind" fn collect(out: usize, matches: *mut Matches) -> usize {
    let layout = LAYOUT.get();
    let taken = layout.and_then(|layout| {
        // SAFETY: Phoenix's own iterator.
        std::panic::catch_unwind(|| unsafe { arrange(matches, layout) }).unwrap_or_default()
    });
    // SAFETY: set before the entry is patched.
    let original: Collect = unsafe { std::mem::transmute(COLLECT.load(Ordering::Acquire)) };
    let built = original(out, matches);
    if let (Some(mut taken), Some(layout)) = (taken, layout) {
        // SAFETY: the collect step calls this on its own iterator, and ours owns the matches that were taken out and
        // no buffer.
        let drop: extern "C-unwind" fn(*mut Matches) = unsafe { std::mem::transmute(layout.drop) };
        drop(&mut taken);
    }
    built
}

/// The `kind` byte's offset and its value in a function that returns a match's optional id: the id when the kind is
/// an emoji and the tag in front of the match is set.
fn emoji_id(image: &Image, function: usize) -> Option<(usize, u8)> {
    const MOST_INSTRUCTIONS: usize = 7;
    const LONGEST: usize = 0x20;
    // Windows has no bounds for a function that small.
    let start = function;
    let last = ops::code(image, start, start + LONGEST)
        .into_iter()
        .take(MOST_INSTRUCTIONS)
        .find(|insn| matches!(insn.op, Op::Return))?;
    let end = last.next();
    let (mut kind, mut tag, mut id) = (None, false, false);
    flow::walk::<()>(image, start, end, |insn, state| {
        let item = |mem| match state.address(mem, 0) {
            flow::Value::Argument(0) => Some(0),
            flow::Value::Offset {
                from: Holder::Argument(0),
                offset,
            } => Some(offset),
            _ => None,
        };
        match insn.op {
            Op::Compare {
                lhs: Operand::Mem(mem),
                rhs: Operand::Imm(value @ 0..=0x7f),
            } => kind = item(mem).map(|at| (at as usize, value as u8)),
            Op::Load { mem, size: 8, .. } => id |= item(mem) == Some(8),
            _ => tag |= insn.mem.and_then(item) == Some(0),
        }
        ControlFlow::Continue(())
    });
    kind.filter(|_| tag && id)
}

/// The stride of a step that empties the iterator in its second argument, and what it calls with that iterator.
fn empties(image: &Image, function: usize) -> Option<(usize, Vec<usize>)> {
    const LARGEST: usize = 0x300;
    let (start, end) = image
        .function_bounds(function)
        .filter(|&(start, end)| start == function && end - start <= LARGEST)?;
    let (mut next, mut last) = (false, false);
    let mut strides = BTreeSet::new();
    let mut takes = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Load { mem, size: 8, .. } => {
                if let flow::Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    ..
                } = state.load(mem, 0, 8)
                {
                    next |= offset == 8;
                    last |= offset == 24;
                }
            }
            Op::Add { dst, src, imm }
                if dst == src && src != Reg::SP && (0x80..0x1000).contains(&imm) && imm % 8 == 0 =>
            {
                strides.insert(imm as usize);
            }
            Op::Call(target)
                if matches!(
                    state.argument(0),
                    flow::Value::Argument(1)
                        | flow::Value::Loaded {
                            from: Holder::Stack,
                            ..
                        }
                ) =>
            {
                takes.extend(super::called(image, target));
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    match strides.into_iter().collect::<Vec<_>>()[..] {
        [stride] if next && last => Some((stride, takes)),
        _ => None,
    }
}

fn locate(image: &Image) -> Result<Layout, String> {
    const TRIGGERS: [i64; 3] = [b'#' as i64, b':' as i64, b'@' as i64];
    let mut builders: Vec<(usize, usize)> = image.functions_in_file(b"composer_autocomplete_query.rs");
    builders.sort_unstable();
    builders.dedup();
    builders.retain(|&(start, end)| {
        let compared: BTreeSet<i64> = ops::code(image, start, end)
            .iter()
            .filter_map(|insn| match insn.op {
                Op::Compare {
                    rhs: Operand::Imm(value),
                    ..
                } => Some(value),
                _ => None,
            })
            .collect();
        TRIGGERS.iter().all(|trigger| compared.contains(trigger))
    });
    let [(builder, _)] = builders[..] else {
        return Err(format!("autocomplete builder not unique ({} matches)", builders.len()));
    };
    let mut steps = image.callees(builder, Callees::CALLS);
    steps.sort_unstable();
    steps.dedup();
    let mut found = Vec::new();
    for step in steps {
        let Some((stride, takes)) = empties(image, step) else {
            continue;
        };
        let Some(&drop) = takes.first() else { continue };
        for convert in image.callees(step, Callees::CALLS) {
            let Some((start, end)) = image.function_bounds(convert).filter(|&(start, _)| start == convert) else {
                continue;
            };
            // The emoji converter asks for the id and then tells a custom emoji by the tag itself.
            let (mut kind, mut tests) = (None, false);
            let mut fields = BTreeSet::new();
            flow::walk::<()>(image, start, end, |insn, state| {
                if let Op::Call(target) = insn.op
                    && state.argument(0) == flow::Value::Argument(1)
                    && let Some(callee) = super::called(image, target)
                {
                    kind = kind.or_else(|| emoji_id(image, callee));
                }
                if let Op::Load { mem, size: 8, .. } = insn.op {
                    tests |= state.address(mem, 0) == flow::Value::Argument(1);
                }
                if let Some(flow::Value::Offset {
                    from: Holder::Argument(1),
                    offset,
                }) = insn.mem.map(|mem| state.address(mem, 0))
                {
                    fields.insert(offset as usize);
                }
                ControlFlow::Continue(())
            });
            if let Some((kind, emoji)) = kind.filter(|_| tests)
                && kind < stride
                && [NAME + 8, SURROGATES].iter().all(|field| fields.contains(field))
            {
                found.push(Layout {
                    collect: step,
                    drop,
                    stride,
                    kind,
                    emoji,
                });
            }
        }
    }
    found.dedup();
    match found[..] {
        [layout] => Ok(layout),
        _ => Err(format!("emoji collect step not unique ({} matches)", found.len())),
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let layout = locate(image)?;
    arguments::forwards(image, layout.collect, ARGUMENTS).map_err(|refusal| refusal.describe("emoji collect step"))?;
    arguments::forwards(image, layout.drop, 1).map_err(|refusal| refusal.describe("emoji match drop"))?;
    let _ = LAYOUT.set(layout);
    // SAFETY: the step takes the hidden return pointer and the iterator, checked above.
    let hook = unsafe { Hook::install(layout.collect, collect as *const () as usize, &COLLECT) }?;
    std::mem::forget(hook);
    natives::register("setSuggestedServerEmojis", |args| {
        let servers = match args[0].as_str() {
            Some("onlyUnicode") => Servers::None,
            Some("currentServer") => Servers::Current,
            _ => Servers::All,
        };
        RULES.write().unwrap_or_else(|error| error.into_inner()).servers = servers;
        Ok(Value::Null)
    });
    natives::register("setFavoriteEmojisFirst", |args| {
        let favorites = args[0].as_array().map(|emojis| {
            emojis
                .iter()
                .filter_map(|emoji| Some(emoji.as_str()?.to_owned()))
                .collect()
        });
        RULES.write().unwrap_or_else(|error| error.into_inner()).favorites = favorites;
        Ok(Value::Null)
    });
    Ok(format!("at {:#x}", layout.collect - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Byte, Offset, Pins, Size};

    #[test]
    fn locates_the_emoji_collect_step() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let layout = locate(&image).expect(variable);
            arguments::forwards(&image, layout.collect, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("emoji collect step")));
            let mut pins = Pins::open(&image, "chat_emojis");
            pins.pin("collect", Address(layout.collect - image.base));
            pins.pin("drop", Address(layout.drop - image.base));
            pins.pin("match_size", Size(layout.stride));
            pins.pin("kind_offset", Offset(layout.kind));
            pins.pin("emoji_byte", Byte(layout.emoji));
        }
    }

    fn emoji(id: Option<u64>, name: &str) -> Match {
        Match {
            emoji: true,
            id,
            names: vec![name.to_owned()],
        }
    }

    #[test]
    fn server_emojis_go_and_favorites_come_first() {
        let matches = [
            Match::default(),
            emoji(None, "thinking"),
            emoji(Some(7), "thonk"),
            emoji(None, "thumbsup"),
            emoji(Some(8), "thumb"),
        ];
        let order = |servers, favorites: Option<&[&str]>, current: &[u64]| {
            let rules = Rules {
                servers,
                favorites: favorites.map(|all| all.iter().map(|&one| one.to_owned()).collect()),
            };
            let (mut order, kept) = rules.order(&matches, &current.iter().copied().collect());
            order.truncate(kept);
            order
        };
        assert_eq!(order(Servers::All, None, &[]), [0, 1, 2, 3, 4]);
        assert_eq!(order(Servers::None, None, &[]), [0, 1, 3]);
        assert_eq!(order(Servers::Current, None, &[8]), [0, 1, 3, 4]);
        assert_eq!(order(Servers::All, Some(&["8", "thumbsup"]), &[]), [0, 3, 4, 1, 2]);
    }

    #[test]
    fn matches_taken_out_stay_owned_behind_the_shortened_iterator() {
        const STRIDE: usize = 0x130;
        let layout = Layout {
            collect: 0,
            drop: 0,
            stride: STRIDE,
            kind: 0x12a,
            emoji: 5,
        };
        let mut memory = vec![0u64; 3 * STRIDE / 8];
        for (at, id) in [(0, Some(7u64)), (1, None), (2, Some(8))] {
            let item = &mut memory[at * STRIDE / 8..][..STRIDE / 8];
            item[0] = u64::from(id.is_some());
            item[1] = id.unwrap_or(1);
            item[0x128 / 8] = 5 << 16;
        }
        let start = memory.as_mut_ptr() as usize;
        let mut matches = Matches {
            buffer: start,
            next: start,
            capacity: 3,
            end: start + 3 * STRIDE,
        };
        RULES.write().unwrap().servers = Servers::None;
        // SAFETY: the iterator holds three matches of this layout.
        let taken = unsafe { arrange(&mut matches, &layout) }.unwrap();
        RULES.write().unwrap().servers = Servers::All;
        assert_eq!(matches.end, start + STRIDE);
        assert_eq!((taken.next, taken.end), (start + STRIDE, start + 3 * STRIDE));
        assert_eq!(
            [memory[1], memory[STRIDE / 8 + 1], memory[2 * STRIDE / 8 + 1]],
            [1, 7, 8]
        );
    }
}
