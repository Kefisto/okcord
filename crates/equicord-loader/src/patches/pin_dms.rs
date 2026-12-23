// PinDMs' order of the DM list. One function answers the channel ids the list shows, and every row, the unread jump
// buttons and Alt+Up/Down read them by index, a row past the end draws nothing. The list only takes a new row count in
// a forced sync, which Phoenix runs when its own DM data changes, so a new layout forces the next one.
//
// The header of a category is a row of its own. The list asks for one more id, and the row's builder is told to draw
// an index past the end there, which leaves an empty row to put the header in. The list finds a row by its id, so a
// header has a made up one there. Alt+Up/Down and what looks DMs up get the ids without them.
// The two targets and the forced sync were found by PhoeCord (GPL-3.0-or-later), hooks/lists.rs and table/lists.rs.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use iced_x86::{Mnemonic, OpKind};
use serde_json::{Value as Json, json};

use super::locate::{functions_referencing, x86_code};
use crate::components::gpui::{self, Div, Gpui};
use crate::components::plugin_modal::hex_to_hsla;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Survivors, choose};
use crate::utils::ops::{Flags, Insn, Op, Operand, Reg, Target, x86_reg};

const IDS_MOST_BYTES: usize = 0x100;
const SYNC_READS: usize = 3;
const MOST_CHANNELS: usize = 4096;
const KEPT_ANSWERS: usize = 8;
const ROW_ARGUMENTS: usize = 7;
const PAST_THE_END: usize = 1 << 40;
const MOST_NAME: usize = 100;

static IDS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static SYNC_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ROW_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ROW: OnceLock<Row> = OnceLock::new();
static FORCE_SYNC: AtomicU8 = AtomicU8::new(0);
static LIST: Mutex<List> = Mutex::new(List::new());

#[derive(Debug, Clone, Copy, PartialEq)]
struct Found {
    ids: usize,
    sync: usize,
}

/// The builder of a row, and what tells the rows of DMs from those above them.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    build: usize,
    /// Where the builder's fifth argument has the number of buttons above the DMs, and whether there is one more.
    buttons: usize,
    another: usize,
    /// The code that draws a row, and the one that counts the rows and finds them by their id.
    draws: Vec<(usize, usize)>,
    counts: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Title {
    name: String,
    color: Option<[f32; 4]>,
}

impl Title {
    fn parse(value: &Json) -> Option<Title> {
        Some(Title {
            name: value["name"].as_str()?.chars().take(MOST_NAME).collect(),
            color: value["color"].as_str().and_then(hex_to_hsla),
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Slice {
    pointer: usize,
    length: usize,
}

#[derive(Debug, Default, PartialEq)]
struct Group {
    channels: Vec<u64>,
    collapsed: bool,
    title: Option<Title>,
}

#[derive(Debug, Default, PartialEq)]
struct Layout {
    groups: Vec<Group>,
    /// Pinned channels keep the order they are pinned in, instead of Phoenix's most recent first.
    custom: bool,
    others_collapsed: bool,
    others: Option<Title>,
    /// Whether a click on the header of the others does something.
    others_close: bool,
    /// Stays in a collapsed group, as in Vencord.
    selected: u64,
}

/// What the ids are asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Use {
    Channels,
    Rows,
    Keys,
}

/// The ids of one layout, alone and with one more for each header, whose group is known by its row.
#[derive(Debug, Default, PartialEq)]
struct Answer {
    ids: Box<[u64]>,
    /// A header has the id of a DM, so that a row drawn as one in between is still a DM.
    rows: Box<[u64]>,
    /// A header has an id of its own, which no channel has.
    keys: Box<[u64]>,
    headers: BTreeMap<usize, usize>,
}

struct List {
    layout: Option<Layout>,
    seen: Vec<u64>,
    stale: bool,
    // A caller may still read an earlier answer, so the last few stay alive.
    answers: VecDeque<Answer>,
}

#[derive(Debug, PartialEq)]
struct Header {
    group: usize,
    title: Title,
    collapsed: bool,
    closes: bool,
}

impl Layout {
    fn shown(&self, members: Vec<u64>, collapsed: bool, titled: bool) -> Vec<u64> {
        if !collapsed {
            return members;
        }
        members
            .into_iter()
            .enumerate()
            .filter(|&(index, channel)| index == 0 && !titled || channel == self.selected)
            .map(|(_, channel)| channel)
            .collect()
    }

    /// The rows of each group, then those of the channels in none. A collapsed one without a header of its own keeps
    /// its first row, which carries it.
    fn sections(&self, ids: &[u64]) -> Vec<Vec<u64>> {
        let listed: HashSet<u64> = ids.iter().copied().collect();
        let mut placed = HashSet::new();
        let mut sections: Vec<Vec<u64>> = self
            .groups
            .iter()
            .map(|group| {
                let own: HashSet<u64> = group.channels.iter().copied().collect();
                let order: &[u64] = if self.custom { &group.channels } else { ids };
                let members = order
                    .iter()
                    .copied()
                    .filter(|id| own.contains(id) && listed.contains(id) && placed.insert(*id))
                    .collect();
                self.shown(members, group.collapsed, group.title.is_some())
            })
            .collect();
        let others = ids.iter().copied().filter(|id| placed.insert(*id)).collect();
        sections.push(self.shown(others, self.others_collapsed, self.others.is_some()));
        sections
    }

    fn header(&self, group: usize) -> Option<Header> {
        let (title, collapsed, closes) = match self.groups.get(group) {
            Some(group) => (&group.title, group.collapsed, true),
            None => (&self.others, self.others_collapsed, self.others_close),
        };
        Some(Header {
            group,
            title: title.clone()?,
            collapsed,
            closes,
        })
    }

    fn lay_out(&self, ids: &[u64]) -> Answer {
        let sections = self.sections(ids);
        let (mut rows, mut headers) = (Vec::with_capacity(ids.len()), BTreeMap::new());
        let mut keys = Vec::with_capacity(ids.len());
        for (group, section) in sections.iter().enumerate() {
            if let (Some(_), Some(&id)) = (self.header(group), section.first().or(ids.first())) {
                headers.insert(rows.len(), group);
                rows.push(id);
                keys.push(group as u64 + 1);
            }
            rows.extend(section);
            keys.extend(section);
        }
        Answer {
            ids: sections.concat().into_boxed_slice(),
            rows: rows.into_boxed_slice(),
            keys: keys.into_boxed_slice(),
            headers,
        }
    }
}

impl List {
    const fn new() -> List {
        List {
            layout: None,
            seen: Vec::new(),
            stale: false,
            answers: VecDeque::new(),
        }
    }

    /// The slice to hand out for Phoenix's `ids`, none to leave them alone.
    fn answer(&mut self, ids: &[u64], used: Use) -> Option<&[u64]> {
        let layout = self.layout.as_ref()?;
        if self.stale || self.seen != ids {
            self.seen = ids.to_vec();
            self.stale = false;
            self.answers.push_back(layout.lay_out(ids));
            while self.answers.len() > KEPT_ANSWERS {
                self.answers.pop_front();
            }
        }
        self.answers.back().map(|answer| match used {
            Use::Channels => &answer.ids[..],
            Use::Rows => &answer.rows[..],
            Use::Keys => &answer.keys[..],
        })
    }

    fn header_at(&self, row: usize) -> Option<Header> {
        let &group = self.answers.back()?.headers.get(&row)?;
        self.layout.as_ref()?.header(group)
    }

    fn heads(&self) -> Vec<Option<u64>> {
        self.layout.as_ref().map_or_else(Vec::new, |layout| {
            layout
                .sections(&self.seen)
                .iter()
                .map(|section| section.first().copied())
                .collect()
        })
    }
}

// The row's builder asks for the ids once. The ids function looks its model up by the two words of the DM state that
// name it, in the app's models.
fn locate_ids(image: &Image) -> Result<usize, String> {
    let callees: BTreeSet<usize> = functions_referencing(image, b"dm-item")
        .into_iter()
        .flat_map(|row| image.callees(row, Callees::CALLS))
        .collect();
    choose(callees, Survivors::One, |callee| {
        let (start, end) = image.function_bounds(callee).ok_or("no bounds")?;
        if end - start > IDS_MOST_BYTES {
            return Err("too large".to_owned());
        }
        // Its answer without a model is the empty slice, a dangling pointer to words.
        let empty = crate::utils::ops::code(image, start, end)
            .iter()
            .any(|insn| matches!(insn.op, Op::Immediate { value: 8, .. }));
        let looks_up = flow::walk(image, start, end, |insn, state| {
            if !matches!(insn.op, Op::Call(_)) {
                return ControlFlow::Continue(());
            }
            let word = |argument: usize| match state.argument(argument) {
                Value::Loaded {
                    from: Holder::Argument(0),
                    offset,
                    size: 4,
                } => Some(offset),
                _ => None,
            };
            let models = matches!(
                state.argument(0),
                Value::Offset {
                    from: Holder::Argument(1),
                    offset: 1..
                }
            );
            ControlFlow::Break(models && word(1).is_some_and(|id| word(2) == Some(id + 4)))
        });
        (looks_up == Some(true) && empty && start == callee)
            .then_some(callee)
            .ok_or_else(|| format!("{:#x} does not look the ids up", callee - image.base))
    })
    .named("DM list ids")
}

// rbx, rbp and r12 to r15, which a call keeps on both ABIs.
const SAVED: [u8; 6] = [3, 5, 12, 13, 14, 15];

fn narrow_copy(image: &Image, insn: &Insn) -> Option<(Reg, Reg)> {
    let ins = *x86_code(image, insn.at, insn.next()).first()?;
    let copies = matches!(ins.mnemonic(), Mnemonic::Mov | Mnemonic::Movzx)
        && ins.op0_kind() == OpKind::Register
        && ins.op1_kind() == OpKind::Register;
    copies
        .then(|| Some((x86_reg(ins.op0_register())?, x86_reg(ins.op1_register())?)))
        .flatten()
}

// The sync reads the ids three times. Its step hands it the force flag it was given itself, after it checked that the
// list is visible and idle.
fn locate_sync(image: &Image, ids: usize) -> Result<usize, String> {
    let mut readers: BTreeMap<usize, usize> = BTreeMap::new();
    for reader in image
        .callers(ids)
        .into_iter()
        .filter_map(|site| image.function_start(site))
    {
        *readers.entry(reader).or_default() += 1;
    }
    let steps: BTreeSet<(usize, usize)> = readers
        .into_iter()
        .filter(|&(_, reads)| reads >= SYNC_READS)
        .flat_map(|(sync, _)| image.callers(sync).into_iter().map(move |site| (sync, site)))
        .filter_map(|(sync, site)| Some((sync, image.function_start(site)?)))
        .collect();
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("DM list sync step"))?;
    let flag = flow::argument_registers(abi)[2];
    choose(steps, Survivors::One, |(sync, step)| {
        let (start, end) = image.function_bounds(step).ok_or("no bounds")?;
        let (mut visible, mut idle, mut forced, mut third) = (false, false, false, None);
        // `state` follows whole registers only, and both flags are copied as smaller ones.
        let mut copies: BTreeMap<Reg, Value> = BTreeMap::new();
        flow::walk::<()>(image, start, end, |insn, state| {
            let value = |copies: &BTreeMap<Reg, Value>, reg: Reg| copies.get(&reg).copied().unwrap_or(state.value(reg));
            if let Flags::Compared(compared) = insn.flags
                && compared.rhs == Operand::Imm(0)
            {
                match compared.lhs {
                    Operand::Reg(reg) => visible |= value(&copies, reg) == Value::Argument(3),
                    Operand::Mem(mem) if compared.size == 8 => {
                        idle |= state.load(mem, 0, 8)
                            == Value::Loaded {
                                from: Holder::Argument(2),
                                offset: 0,
                                size: 8,
                            };
                    }
                    _ => {}
                }
            }
            if let Op::Call(target) = insn.op {
                let target = match target {
                    Target::Direct(target) => Some(target),
                    Target::Slot(slot) => image.slot(slot, crate::utils::image::Slots::InCode),
                    _ => None,
                };
                if target == Some(sync) {
                    third = Some(value(&copies, flag));
                    forced |= visible && idle && third == Some(Value::Argument(4));
                }
            }
            let copied = narrow_copy(image, insn).map(|(dst, src)| (dst, value(&copies, src)));
            let called = matches!(insn.op, Op::Call(_));
            copies.retain(|reg, _| insn.writes & reg.bit() == 0 && !(called && !SAVED.contains(&reg.0)));
            copies.extend(copied);
            ControlFlow::Continue(())
        });
        forced.then_some(step).ok_or_else(|| {
            format!(
                "{:#x} passes {third:?} on, visible tested {visible}, idle tested {idle}",
                step - image.base
            )
        })
    })
    .named("DM list sync step")
}

fn locate(image: &Image) -> Result<Found, String> {
    let ids = locate_ids(image)?;
    arguments::forwards(image, ids, 2).map_err(|refusal| refusal.describe("DM list ids"))?;
    Ok(Found {
        ids,
        sync: locate_sync(image, ids)?,
    })
}

/// The builder of the rows, which reads the buttons above the DMs before anything else.
fn locate_row(image: &Image, found: Found) -> Result<Row, String> {
    let builders: Vec<usize> = functions_referencing(image, b"dm-item")
        .into_iter()
        .filter(|&at| functions_referencing(image, b"dm-top-item").contains(&at))
        .collect();
    let [build] = builders[..] else {
        return Err(format!("row builder not unique ({} matches)", builders.len()));
    };
    let (start, end) = image.function_bounds(build).ok_or("row builder has no bounds")?;
    let mut loads = Vec::new();
    let compared = flow::walk(image, start, end, |insn, state| {
        match insn.op {
            Op::Load { mem, size, .. } => {
                if let Value::Offset {
                    from: Holder::Argument(4),
                    offset,
                } = state.address(mem, 0)
                {
                    loads.push((size, offset as usize));
                }
            }
            Op::Compare {
                lhs: Operand::Reg(lhs),
                rhs: Operand::Reg(_),
            } if state.value(lhs) == Value::Argument(3) => return ControlFlow::Break(()),
            Op::Call(_) => return ControlFlow::Break(()),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let (Some(()), [(8, buttons), (1, another)]) = (compared, &loads[..]) else {
        return Err(format!("buttons above the DMs unclear ({loads:x?})"));
    };
    arguments::forwards(image, build, ROW_ARGUMENTS).map_err(|refusal| refusal.describe("DM row builder"))?;
    let sites = image.callers(found.ids);
    let drawn = image.callees(build, Callees::CALLS);
    let stepped = image.callees(found.sync, Callees::CALLS);
    let (mut draws, mut counts) = (BTreeSet::new(), BTreeSet::new());
    for &site in &sites {
        let Some((reader, end)) = image.function_bounds(site) else {
            continue;
        };
        if reader == build || drawn.contains(&reader) {
            draws.insert((reader, end));
        } else if stepped.contains(&reader) {
            // The sync asks a last time to tell the analytics about the first DMs, which are not to have headers.
            let last = sites.iter().copied().filter(|site| (reader..end).contains(site)).max();
            counts.insert((reader, last.unwrap_or(end)));
            let scrolls = image.callees(reader, Callees::CALLS);
            counts.extend(
                sites
                    .iter()
                    .filter_map(|&site| image.function_bounds(site))
                    .filter(|&(callee, _)| callee != reader && scrolls.contains(&callee)),
            );
        }
    }
    Ok(Row {
        build,
        buttons: *buttons,
        another: *another,
        draws: draws.into_iter().collect(),
        counts: counts.into_iter().collect(),
    })
}

fn draw_header(g: &Gpui, header: &Header) -> Div {
    const DEFAULT: [f32; 4] = [0.6, 0.06, 0.65, 1.0];
    let color = header.title.color.unwrap_or(DEFAULT);
    let mut line = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.position, 1u8);
        style.px::<4>(style.layout.inset, 0.0);
        style.px::<1>(style.layout.padding + 8, 8.0);
        style.px::<1>(style.layout.padding + 24, 16.0);
        style.put(style.layout.align_items, 4u8);
        style.px::<2>(style.layout.gap, 4.0);
    });
    line = g.child(line, g.text(&header.title.name, 14.0, 600.0, color));
    let group = header.group.to_string();
    if header.closes {
        let arrow = if header.collapsed { "\u{25b8}" } else { "\u{25be}" };
        line = g.child(line, g.text(arrow, 14.0, 600.0, color));
        line = g.attach_left_click_owned(line, &group, |group: &str, _: *mut c_void| clicked(group, 0));
    }
    g.attach_right_click_owned(line, &group, |group: &str, _: *mut c_void| clicked(group, 2))
}

fn clicked(group: &str, button: u8) {
    if let Ok(group) = group.parse::<usize>() {
        crate::bridge::dispatch_event("equicord:dm-header", json!({ "group": group, "button": button }));
    }
}

/// # Safety
///
/// `buttons` is the builder's fifth argument.
unsafe fn header_at(index: usize, buttons: *const u8) -> Option<Header> {
    let row = ROW.get()?;
    if buttons.is_null() || !gpui::is_ready() {
        return None;
    }
    // SAFETY: the locator saw the builder read these before it compares the index with them.
    let above =
        unsafe { buttons.add(row.buttons).cast::<usize>().read() + usize::from(buttons.add(row.another).read()) + 1 };
    LIST.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .header_at(index.checked_sub(above)?)
}

type Build =
    extern "C-unwind" fn(*mut [u64; 4], usize, usize, usize, *const u8, usize, *const *mut c_void) -> *mut [u64; 4];

extern "C-unwind" fn build_row(
    out: *mut [u64; 4],
    state: usize,
    list: usize,
    index: usize,
    buttons: *const u8,
    a: usize,
    context: *const *mut c_void,
) -> *mut [u64; 4] {
    // SAFETY: Phoenix's own argument, alive for the call.
    let header = std::panic::catch_unwind(|| unsafe { header_at(index, buttons) }).unwrap_or_default();
    // SAFETY: set before the entry is patched.
    let original: Build = unsafe { std::mem::transmute(ROW_TRAMP.load(Ordering::Acquire)) };
    let Some(header) = header else {
        return original(out, state, list, index, buttons, a, context);
    };
    let built = original(out, state, list, PAST_THE_END, buttons, a, context);
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: Phoenix just built the row into `out`, which gets a div that has it.
        unsafe {
            if out.is_null() || (*out)[0] == 0 || context.is_null() {
                return;
            }
            gpui::render_with_app(context.read(), || {
                let g = Gpui;
                let row = g.style(g.div(), |style| {
                    style.put(style.layout.position, 0u8);
                    style.width(1.0);
                });
                let row = g.push_any(row, out.read());
                g.into_any(g.child(row, draw_header(&g, &header)), out.cast());
            });
        }
    });
    built
}

/// What the code that asks from here does with the ids.
fn used_at(caller: usize) -> Use {
    let within = |ranges: &[(usize, usize)]| ranges.iter().any(|&(start, end)| (start..end).contains(&caller));
    match ROW.get() {
        Some(row) if within(&row.draws) => Use::Rows,
        Some(row) if within(&row.counts) => Use::Keys,
        _ => Use::Channels,
    }
}

extern "C" fn answered(slice: *mut Slice, caller: usize) {
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: the ids function's own answer, which stays alive while its caller reads it.
        let ids = unsafe {
            let Slice { pointer, length } = slice.read();
            if pointer == 0 || length == 0 || length > MOST_CHANNELS {
                return;
            }
            std::slice::from_raw_parts(pointer as *const u64, length)
        };
        let mut list = LIST.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(answer) = list.answer(ids, used_at(caller)) {
            // SAFETY: as above, and the answer outlives the next few calls.
            unsafe {
                slice.write(Slice {
                    pointer: answer.as_ptr() as usize,
                    length: answer.len(),
                });
            }
        }
    });
}

#[cfg(not(windows))]
extern "C-unwind" fn ids_detour(state: usize, app: usize) -> Slice {
    // SAFETY: set before the entry is patched. A pair of words comes back in rax and rdx, as from Rust.
    let original: extern "C-unwind" fn(usize, usize) -> Slice =
        unsafe { std::mem::transmute(IDS_TRAMP.load(Ordering::Acquire)) };
    let mut slice = original(state, app);
    answered(&mut slice, 0);
    slice
}

#[cfg(windows)]
unsafe extern "C" {
    fn eq_dm_ids_entry();
}

// ASM: a slice comes back in rax and rdx, which no Win64 C function can return.
#[cfg(windows)]
core::arch::global_asm!(
    ".globl eq_dm_ids_entry",
    ".def eq_dm_ids_entry; .scl 2; .type 32; .endef",
    ".p2align 4",
    ".seh_proc eq_dm_ids_entry",
    "eq_dm_ids_entry:",
    "    sub rsp, 0x38",
    "    .seh_stackalloc 0x38",
    "    .seh_endprologue",
    "    call qword ptr [rip + {original}]",
    "    mov [rsp + 0x20], rax",
    "    mov [rsp + 0x28], rdx",
    "    lea rcx, [rsp + 0x20]",
    "    mov rdx, [rsp + 0x38]",
    "    call {answered}",
    "    mov rax, [rsp + 0x20]",
    "    mov rdx, [rsp + 0x28]",
    "    add rsp, 0x38",
    "    ret",
    "    .seh_endproc",
    original = sym IDS_TRAMP,
    answered = sym answered,
);

// ASM: sets the step's force flag once when a layout waits for it and the step is about to sync, which it tells by the
// two tests the locator checked, in their order. Everything else reaches the step as it came.
#[cfg(windows)]
#[unsafe(naked)]
unsafe extern "C" fn sync_entry() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {force}], 0",
        "je 2f",
        "test r9b, r9b",
        "je 2f",
        "cmp qword ptr [r8], 0",
        "jne 2f",
        "mov byte ptr [rip + {force}], 0",
        "mov byte ptr [rsp + 0x28], 1",
        "2:",
        "jmp qword ptr [rip + {original}]",
        force = sym FORCE_SYNC,
        original = sym SYNC_TRAMP,
    );
}

#[cfg(not(windows))]
#[unsafe(naked)]
unsafe extern "C" fn sync_entry() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {force}], 0",
        "je 2f",
        "test cl, cl",
        "je 2f",
        "cmp qword ptr [rdx], 0",
        "jne 2f",
        "mov byte ptr [rip + {force}], 0",
        "mov r8d, 1",
        "2:",
        "jmp qword ptr [rip + {original}]",
        force = sym FORCE_SYNC,
        original = sym SYNC_TRAMP,
    );
}

fn channel(id: &Json) -> Result<u64, String> {
    id.as_str()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| "setDmListLayout expects channel ids as strings".to_owned())
}

fn parse(layout: &Json) -> Result<Option<Layout>, String> {
    if layout.is_null() {
        return Ok(None);
    }
    let groups = layout["groups"].as_array().ok_or("setDmListLayout expects groups")?;
    Ok(Some(Layout {
        groups: groups
            .iter()
            .map(|group| {
                let channels = group["channels"].as_array().ok_or("setDmListLayout expects channels")?;
                Ok(Group {
                    channels: channels.iter().map(channel).collect::<Result<_, _>>()?,
                    collapsed: group["collapsed"].as_bool().unwrap_or(false),
                    title: Title::parse(group),
                })
            })
            .collect::<Result<_, String>>()?,
        custom: layout["custom"].as_bool().unwrap_or(false),
        others_collapsed: layout["othersCollapsed"].as_bool().unwrap_or(false),
        others: Title::parse(&layout["others"]),
        others_close: layout["others"]["closes"] == true,
        selected: channel(&layout["selected"]).unwrap_or(0),
    }))
}

fn set_layout(args: &Json) -> Result<Json, String> {
    let layout = parse(&args[0])?;
    let mut list = LIST.lock().unwrap_or_else(PoisonError::into_inner);
    if list.layout == layout {
        return Ok(Json::Null);
    }
    list.layout = layout;
    list.stale = true;
    drop(list);
    FORCE_SYNC.store(1, Ordering::Release);
    #[cfg(not(test))]
    crate::components::gpui::redraw_workspace();
    Ok(Json::Null)
}

fn heads(_: &Json) -> Result<Json, String> {
    let heads = LIST.lock().unwrap_or_else(PoisonError::into_inner).heads();
    Ok(heads
        .into_iter()
        .map(|head| head.map_or(Json::Null, |id| json!(id.to_string())))
        .collect())
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("PinDMs: {err}"),
    };
    #[cfg(windows)]
    let ids = eq_dm_ids_entry as *const () as usize;
    #[cfg(not(windows))]
    let ids = ids_detour as *const () as usize;
    // SAFETY: the ids function takes the state and the app and returns a slice, the step gets every register and stack
    // word as it came but for its own force flag.
    match unsafe {
        Hook::install_all(&[
            (found.ids, ids, &IDS_TRAMP),
            (found.sync, sync_entry as *const () as usize, &SYNC_TRAMP),
        ])
    } {
        Ok(()) => {
            natives::register("setDmListLayout", set_layout);
            natives::register("dmListHeads", heads);
            format!(
                "PinDMs: hooked the DM list ids at {:#x}, its sync step at {:#x}, {}",
                found.ids - image.base,
                found.sync - image.base,
                install_headers(image, found),
            )
        }
        Err((_, err)) => format!("PinDMs: hook failed: {err}"),
    }
}

// Only the entry for Windows says who asks for the ids.
fn install_headers(image: &Image, found: Found) -> String {
    if !cfg!(windows) {
        return "headers in the first rows".to_owned();
    }
    let row = match locate_row(image, found) {
        Ok(row) => row,
        Err(error) => return format!("header rows off ({error})"),
    };
    // SAFETY: the builder writes an `AnyElement` to its hidden first argument, and the detour forwards all it takes.
    match unsafe { Hook::install(row.build, build_row as *const () as usize, &ROW_TRAMP) } {
        Ok(hook) => std::mem::forget(hook),
        Err(error) => return format!("header rows off ({error})"),
    }
    let at = row.build - image.base;
    let _ = ROW.set(row);
    natives::register("drawsDmHeaders", |_| Ok(Json::Bool(true)));
    format!("header rows at {at:#x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(collapsed: bool, custom: bool, selected: u64) -> Layout {
        Layout {
            groups: vec![
                Group {
                    channels: vec![30, 10, 99],
                    collapsed,
                    title: None,
                },
                Group {
                    channels: vec![40],
                    collapsed: false,
                    title: None,
                },
            ],
            custom,
            others_collapsed: false,
            others: None,
            others_close: false,
            selected,
        }
    }

    #[test]
    fn pinned_dms_come_first_in_their_groups_and_a_closed_one_is_left_out() {
        let ids = [10, 20, 30, 40, 50];
        assert_eq!(layout(false, false, 0).sections(&ids).concat(), [10, 30, 40, 20, 50]);
        assert_eq!(layout(false, true, 0).sections(&ids).concat(), [30, 10, 40, 20, 50]);
    }

    #[test]
    fn a_collapsed_group_keeps_its_first_row_and_the_open_channel() {
        let ids = [10, 20, 30, 40, 50];
        assert_eq!(layout(true, true, 0).sections(&ids).concat(), [30, 40, 20, 50]);
        assert_eq!(layout(true, true, 10).sections(&ids).concat(), [30, 10, 40, 20, 50]);
        let others = Layout {
            others_collapsed: true,
            ..layout(false, false, 0)
        };
        assert_eq!(others.sections(&ids).concat(), [10, 30, 40, 20]);
    }

    #[test]
    fn a_header_has_a_row_of_its_own_that_only_the_list_sees() {
        let title = |name: &str| {
            Some(Title {
                name: name.to_owned(),
                color: None,
            })
        };
        let ids = [10, 20, 30, 40, 50];
        let mut titled = layout(true, false, 0);
        titled.groups[0].title = title("Close");
        titled.groups[1].title = title("Work");
        titled.others = title("Direct Messages");
        let mut list = List::new();
        list.layout = Some(titled);
        list.stale = true;
        assert_eq!(list.answer(&ids, Use::Channels).unwrap(), [40, 20, 50]);
        assert_eq!(list.answer(&ids, Use::Rows).unwrap(), [10, 40, 40, 20, 20, 50]);
        assert_eq!(list.answer(&ids, Use::Keys).unwrap(), [1, 2, 40, 3, 20, 50]);
        let headers: Vec<_> = (0..6)
            .map(|row| list.header_at(row).map(|header| header.title.name))
            .collect();
        assert_eq!(
            headers.iter().flatten().collect::<Vec<_>>(),
            ["Close", "Work", "Direct Messages"]
        );
        assert_eq!(
            (headers[0].is_some(), headers[1].is_some(), headers[3].is_some()),
            (true, true, true)
        );
        assert!(!list.header_at(3).unwrap().closes);
        assert!(list.answer(&[], Use::Rows).unwrap().is_empty());
    }

    #[test]
    fn an_answer_is_reused_until_the_list_or_the_layout_changes() {
        let mut list = List::new();
        assert_eq!(list.answer(&[1, 2], Use::Rows), None);
        list.layout = Some(layout(false, false, 0));
        list.stale = true;
        let first = list.answer(&[20, 40], Use::Rows).unwrap().as_ptr();
        assert_eq!(list.answer(&[20, 40], Use::Rows).unwrap(), [40, 20]);
        assert_eq!(list.answers.len(), 1);
        for id in 0..KEPT_ANSWERS as u64 - 1 {
            list.answer(&[id, 40], Use::Rows);
        }
        assert!(list.answers.iter().any(|answer| answer.rows.as_ptr() == first));
        assert_eq!(list.heads(), [None, Some(40), Some(6)]);
        list.layout = None;
        assert_eq!(list.answer(&[20, 40], Use::Rows), None);
    }

    #[test]
    fn a_layout_is_checked_before_it_is_taken() {
        assert_eq!(parse(&json!(null)), Ok(None));
        let parsed = parse(&json!({ "groups": [{ "channels": ["30"], "collapsed": true }], "custom": true })).unwrap();
        assert_eq!(parsed.unwrap().groups[0].channels, [30]);
        assert!(parse(&json!({ "groups": [{ "channels": [30] }] })).is_err());
        assert!(parse(&json!({})).is_err());
    }

    #[test]
    fn the_sync_entry_forces_one_sync_of_a_visible_idle_list() {
        extern "C" fn step(_: usize, _: usize, _: *const u64, _: u8, force: u8) -> u8 {
            force
        }
        SYNC_TRAMP.store(step as *const () as usize, Ordering::Release);
        // SAFETY: the entry jumps to `step`, which has this signature.
        let entry: extern "C" fn(usize, usize, *const u64, u8, u8) -> u8 =
            unsafe { std::mem::transmute(sync_entry as *const ()) };
        let (idle, busy) = (0, 1);
        FORCE_SYNC.store(0, Ordering::Release);
        assert_eq!(entry(1, 2, &idle, 1, 0), 0);
        FORCE_SYNC.store(1, Ordering::Release);
        assert_eq!(entry(1, 2, std::ptr::null(), 0, 0), 0);
        assert_eq!(entry(1, 2, &busy, 1, 0), 0);
        assert_eq!(entry(1, 2, &idle, 1, 0), 1);
        assert_eq!(entry(1, 2, &idle, 1, 0), 0);
    }

    #[test]
    fn locates_the_dm_list() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "pin_dms");
            pins.pin("ids", Address(found.ids - image.base));
            pins.pin("sync", Address(found.sync - image.base));
            if variable == "EQUICORD_TEST_PE" {
                let row = locate_row(&image, found).unwrap_or_else(|error| panic!("{variable}: {error}"));
                pins.pin("row", Address(row.build - image.base));
                assert_eq!((row.buttons, row.another), (0x10, 0x18));
                assert_eq!((row.draws.len(), row.counts.len()), (2, 2), "{row:x?}");
                let sites = image.callers(found.ids);
                let counted = |site: &usize| row.counts.iter().any(|&(start, end)| (start..end).contains(site));
                assert_eq!(sites.iter().filter(|site| counted(site)).count(), 5, "{row:x?}");
            }
        }
    }
}
