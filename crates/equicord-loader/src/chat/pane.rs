//! Reply and Edit Message as Phoenix runs them itself. Its message menu, hover bar and keybinds all end in one function
//! of the chat pane, `run(&(pane, window, context), command, message, shift)`.
//!
//! That function was found by PhoeCord (GPL-3.0-or-later). What ends a reply or an edit and what reports a message are
//! functions of their own, see `pane_steps`.

use std::cell::Cell;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use iced_x86::{Mnemonic, OpKind, Register};
use serde_json::{Value, json};

use super::pane_steps::{self, Steps};
use crate::api::gateway::{self, Verdict};
use crate::components::gpui::Gpui;
use crate::patches::better_upload_button;
use crate::patches::locate::functions_referencing;
use crate::patches::open_channel::{self, Vtable};
use crate::plugin_api::composer;
use crate::plugin_api::extensions;
use crate::plugin_api::notifications::run_on_app;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{self, Op};

const PANE: &str = "discord_desktop_chat::chat::pane::ChatPaneView";
const REPLY: u8 = 0;
const EDIT: u8 = 1;
const MOST_COMMANDS: u8 = 32;
/// The kinds of channel a reply shows no mention switch in, as the bits of Phoenix's own test.
const DIRECT_KINDS: u64 = 0x4000a;
const FEWEST_ACTIONS: usize = 8;
const MOST_PANES: usize = 16;
const MOST_STARTED: usize = 64;

static RUN: AtomicUsize = AtomicUsize::new(0);
static START_REPLY: AtomicUsize = AtomicUsize::new(0);
static FORWARD: AtomicU8 = AtomicU8::new(0);
static THREAD: AtomicU8 = AtomicU8::new(0);
static STEPS: OnceLock<Steps> = OnceLock::new();
static PANES: Mutex<Vec<(u64, [u64; 4])>> = Mutex::new(Vec::new());
static STARTED: Mutex<Vec<Started>> = Mutex::new(Vec::new());

/// The last reply started in a channel since something was sent there. Phoenix does not say when one is dropped, or when
/// its ping is switched in the reply bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Started {
    channel: u64,
    /// 0 in a direct message.
    guild: u64,
    pub message: u64,
    pub mention: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Command {
    act: Act,
    pane: [u64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Run {
        kind: u8,
        message: u64,
        shift: bool,
        /// The caller chose the mention, so no plugin is asked.
        decided: bool,
    },
    CloseReply,
    CloseEditor,
    Report(u64),
    AttachMenu,
}

thread_local! {
    static DECIDED: Cell<bool> = const { Cell::new(false) };
}

static IN_PANE: Vtable = Vtable {
    drop: 0,
    size: size_of::<Command>(),
    align: align_of::<Command>(),
    call: [in_pane as *const c_void; 3],
};

/// The chat pane's command runner, which the menu, the hover bar and the keybinds of a message call.
pub(super) fn runner(image: &Image) -> Result<usize, String> {
    let found: Vec<usize> = functions_referencing(image, b"message-actions")
        .into_iter()
        .filter(|&function| image.callers(function).len() >= FEWEST_ACTIONS)
        .collect();
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("message command runner not unique ({} matches)", found.len())),
    }
}

/// Where the runner's jump table sends `command`.
fn arm(image: &Image, runner: usize, command: u8) -> Result<usize, String> {
    let (start, end) = image.function_bounds(runner).ok_or("message command has no bounds")?;
    let code = crate::patches::locate::x86_code(image, start, end);
    let jump = code
        .iter()
        .position(|ins| ins.mnemonic() == Mnemonic::Jmp && ins.op0_kind() == OpKind::Register)
        .ok_or("message command has no jump table")?;
    let (index, table) = code[..jump]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, ins)| ins.mnemonic() == Mnemonic::Movsxd && ins.memory_index() != Register::None)
        .map(|(index, ins)| (index, ins.memory_base()))
        .ok_or("message command reads no jump table")?;
    let table = code[..index]
        .iter()
        .rev()
        .find(|ins| ins.mnemonic() == Mnemonic::Lea && ins.op0_register() == table && ins.is_ip_rel_memory_operand())
        .map(|ins| ins.ip_rel_memory_address() as usize)
        .ok_or("message command forms no jump table")?;
    let target = table.wrapping_add_signed(image.read_i32(table + 4 * usize::from(command)) as isize);
    (start..end)
        .contains(&target)
        .then_some(target)
        .ok_or_else(|| format!("message command {command} leaves its function"))
}

/// Whether `function` reads its argument `n` before it calls anything.
fn takes(image: &Image, function: usize, n: usize) -> bool {
    let (Some((start, end)), Ok(abi)) = (image.function_bounds(function), arguments::abi(image)) else {
        return false;
    };
    let register = flow::argument_registers(abi)[n];
    flow::walk(image, start, end, |insn, state| {
        if insn.reads & register.bit() != 0 && state.value(register) == flow::Value::Argument(n as u8) {
            return ControlFlow::Break(true);
        }
        match insn.op {
            Op::Call(_) => ControlFlow::Break(false),
            _ => ControlFlow::Continue(()),
        }
    }) == Some(true)
}

/// `start(&context, message, mention, mention_switch)`, which the runner calls for a reply alone.
fn locate_reply(image: &Image, runner: usize) -> Result<usize, String> {
    const REACH: usize = 0x100;
    let (start, end) = image.function_bounds(runner).ok_or("message command has no bounds")?;
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(target) = insn.op
            && state.argument(0) == flow::Value::Argument(0)
            && state.argument(1) == flow::Value::Argument(2)
            && let Some(callee) = super::called(image, target)
            && takes(image, callee, 3)
        {
            found.push(callee);
        }
        ControlFlow::Continue(())
    });
    found.sort_unstable();
    found.dedup();
    let [reply] = found[..] else {
        return Err(format!("reply starter not unique ({} matches)", found.len()));
    };
    // Only a reply asks what kind of channel it is in, to tell whether a mention means anything there.
    let at = arm(image, runner, REPLY)?;
    let asks = ops::code(image, at, end.min(at + REACH))
        .iter()
        .any(|insn| matches!(insn.op, Op::Immediate { value, .. } if value & 0xffff_ffff == DIRECT_KINDS));
    asks.then_some(reply)
        .ok_or_else(|| "message command 0 is not the reply".to_owned())
}

/// Editing takes the message alone, so its arm is one call with the context and the message.
fn check_edit(image: &Image, runner: usize) -> Result<(), String> {
    const REACH: usize = 0x20;
    let at = arm(image, runner, EDIT)?;
    let code = ops::code(image, at, at + REACH);
    let call = code.iter().position(|insn| matches!(insn.op, Op::Call(_)));
    let moves = |count: usize| code[..count].iter().all(|insn| matches!(insn.op, Op::Move { .. }));
    match call {
        Some(2) if moves(2) => Ok(()),
        _ => Err("message command 1 is not the edit".to_owned()),
    }
}

/// # Safety
///
/// `cx` is the Context of the ChatPaneView showing `channel`, on the main thread.
pub(crate) unsafe fn remember(channel: u64, cx: usize) {
    if RUN.load(Ordering::Relaxed) == 0 || !extensions::is_snowflake(channel) {
        return;
    }
    // SAFETY: a Context is the App and then the view's WeakEntity.
    let [_, handle @ ..] = unsafe { (cx as *const [u64; 5]).read() };
    let mut panes = PANES.lock().unwrap_or_else(|error| error.into_inner());
    panes.retain(|(_, [id, ..])| *id != handle[0]);
    if panes.len() >= MOST_PANES {
        panes.remove(0);
    }
    panes.push((channel, handle));
}

unsafe extern "C-unwind" fn in_pane(
    command: *const Command,
    pane: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let window = Gpui::main_window();
    let run = RUN.load(Ordering::Acquire);
    if window == 0 || run == 0 {
        return;
    }
    // SAFETY: `send` keeps the command alive for the update and Phoenix leases the pane to this closure. The runner
    // borrows the pane, its window and its Context, the layout its own callers build on their stack.
    unsafe {
        let Command {
            act,
            pane: [id, counts, low, high],
        } = *command;
        let mut cx = [app as u64, id, counts, low, high];
        match (act, STEPS.get()) {
            (
                Act::Run {
                    kind,
                    message,
                    shift,
                    decided,
                },
                _,
            ) => {
                let context = [pane as usize, window, cx.as_mut_ptr() as usize];
                let run: extern "C-unwind" fn(*const [usize; 3], u8, u64, bool) = std::mem::transmute(run);
                DECIDED.set(decided);
                run(&context, kind, message, shift);
                DECIDED.set(false);
            }
            (Act::CloseReply, Some(steps)) => steps.close_reply(pane, &mut cx),
            (Act::CloseEditor, Some(steps)) => steps.close_editor(pane, &mut cx),
            (Act::Report(message), Some(steps)) => steps.report(pane, message, &mut cx),
            (Act::AttachMenu, _) => {
                better_upload_button::open_menu(pane, window as *mut c_void, cx.as_mut_ptr().cast());
            }
            (_, None) => {}
        }
    }
}

fn send(app: *mut c_void, command: Command) {
    let Some(update) = open_channel::update_entity() else {
        return;
    };
    // SAFETY: run_on_app runs this on the main thread with the App.
    if !unsafe { composer::is_live(app, command.pane[0]) } {
        let mut panes = PANES.lock().unwrap_or_else(|error| error.into_inner());
        panes.retain(|(_, handle)| handle[0] != command.pane[0]);
        return;
    }
    // SAFETY: the type-erased App::update_entity takes the app, the entity, its type name and a boxed closure's data
    // and vtable. Phoenix handed out this handle, and the closure only borrows the command.
    unsafe {
        let update: extern "C-unwind" fn(
            *mut c_void,
            *const [u64; 4],
            *const u8,
            usize,
            *const Command,
            *const Vtable,
        ) = std::mem::transmute(update);
        update(app, &command.pane, PANE.as_ptr(), PANE.len(), &command, &IN_PANE);
    }
}

fn pane_of(channel: u64) -> Option<[u64; 4]> {
    PANES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .rev()
        .find(|(shown, _)| *shown == channel)
        .map(|&(_, handle)| handle)
}

/// The entity of the pane that shows `channel`.
pub(super) fn entity_of(channel: u64) -> Option<u64> {
    pane_of(channel).map(|handle| handle[0])
}

fn act(channel: &Value, act: Act) -> Result<Value, String> {
    let channel = super::id(channel).ok_or("expected a channel id")?;
    let Some(pane) = pane_of(channel).filter(|_| open_channel::update_entity().is_some()) else {
        return Ok(Value::Bool(false));
    };
    Ok(Value::Bool(run_on_app(move |app| send(app, Command { act, pane }))))
}

/// Whether a pane that was drawn takes commands.
pub(crate) fn takes_commands() -> bool {
    RUN.load(Ordering::Relaxed) != 0 && open_channel::update_entity().is_some()
}

/// Opens the menu of the button left of a channel's message box.
pub(crate) fn open_attach_menu(channel: &str) -> Result<(), String> {
    act(&Value::String(channel.to_owned()), Act::AttachMenu).map(|_| ())
}

fn message_command(kind: u8, args: &Value) -> Result<Value, String> {
    let message = super::id(&args[1]).ok_or("expected a message id")?;
    act(
        &args[0],
        Act::Run {
            kind,
            message,
            shift: args[2]["shift"] == true || args[2]["mention"] == false,
            decided: args[2]["mention"].is_boolean(),
        },
    )
}

/// The command whose arm forms the address of `text`, straight or behind its first branches.
fn command_with(image: &Image, runner: usize, text: &[u8]) -> Result<u8, String> {
    const REACH: usize = 0x140;
    const TAIL: usize = 0x40;
    let forms = |from: usize, reach: usize| {
        let code = ops::code(image, from, from + reach);
        let last = code
            .iter()
            .position(|insn| matches!(insn.op, Op::Jump(_) | Op::Return))
            .unwrap_or(code.len());
        let hit = code[..last]
            .iter()
            .any(|insn| matches!(insn.op, Op::Address { target, .. } if image.read(target, text.len()) == Some(text)));
        let branches: Vec<usize> = code[..last]
            .iter()
            .filter_map(|insn| match insn.op {
                Op::Branch(target) => Some(target),
                _ => None,
            })
            .collect();
        (hit, branches)
    };
    let found: Vec<u8> = (0..MOST_COMMANDS)
        .map_while(|command| Some((command, arm(image, runner, command).ok()?)))
        .filter(|&(_, at)| {
            let (hit, branches) = forms(at, REACH);
            hit || branches.into_iter().any(|branch| forms(branch, TAIL).0)
        })
        .map(|(command, _)| command)
        .collect();
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("{} message commands use {}", found.len(), text.escape_ascii())),
    }
}

type StartReply = extern "C-unwind" fn(usize, u64, bool, bool);

/// What plugins make of a reply about to start: whether it mentions, and whether the mention switch shows.
fn asked(message: u64, mention: bool, switch: bool) -> Option<(bool, bool)> {
    const EVENT: &str = "equicord:reply-before";
    if DECIDED.get() || !gateway::has_before(EVENT) {
        return None;
    }
    let row = super::row::seen(message);
    let id = |id: Option<u64>| id.filter(|&id| id != 0).map(|id| id.to_string());
    let data = json!({
        "messageId": message.to_string(),
        "channelId": id(row.map(|row| row.channel)),
        "guildId": id(row.map(|row| row.guild)),
        "authorId": id(row.map(|row| row.author)),
        "mention": mention,
        "toggle": switch,
    });
    let Some(Verdict::Replace(answer)) = gateway::local(EVENT, data.to_string()) else {
        return None;
    };
    let answer: Value = serde_json::from_str(&answer).ok()?;
    Some((
        answer["mention"].as_bool().unwrap_or(mention),
        answer["toggle"].as_bool().unwrap_or(switch),
    ))
}

fn started(reply: Started) {
    let mut replies = STARTED.lock().unwrap_or_else(|error| error.into_inner());
    replies.retain(|other| other.channel != reply.channel);
    if replies.len() == MOST_STARTED {
        replies.remove(0);
    }
    replies.push(reply);
}

/// The reply that something sent in `channel` answers, which ends it.
pub(crate) fn take_reply(channel: u64) -> Option<Started> {
    let mut replies = STARTED.lock().unwrap_or_else(|error| error.into_inner());
    let at = replies.iter().position(|reply| reply.channel == channel)?;
    Some(replies.remove(at))
}

fn started_reply(args: &Value) -> Result<Value, String> {
    let channel = super::id(&args[0]).ok_or("startedReply: argument 1 is not a channel id")?;
    let reply = take_reply(channel);
    if let Some(reply) = reply.filter(|_| args[1] != true) {
        started(reply);
    }
    Ok(reply.map_or(Value::Null, |reply| {
        json!({
            "messageId": reply.message.to_string(),
            "guildId": (reply.guild != 0).then(|| reply.guild.to_string()),
            "mention": reply.mention,
        })
    }))
}

extern "C-unwind" fn start_reply(context: usize, message: u64, mention: bool, switch: bool) {
    let (mention, switch) = std::panic::catch_unwind(|| {
        let (mention, switch) = asked(message, mention, switch).unwrap_or((mention, switch));
        if let Some(row) = super::row::seen(message) {
            started(Started {
                channel: row.channel,
                guild: row.guild,
                message,
                mention,
            });
        }
        (mention, switch)
    })
    .unwrap_or((mention, switch));
    // SAFETY: set before the entry is patched.
    let original: StartReply = unsafe { std::mem::transmute(START_REPLY.load(Ordering::Acquire)) };
    original(context, message, mention, switch);
}

/// Puts the hook that asks plugins about a reply in place.
fn ask_before_reply(image: &Image, reply: usize) -> Result<(), String> {
    arguments::forwards(image, reply, 4).map_err(|refusal| refusal.describe("reply starter"))?;
    // SAFETY: the starter takes the four arguments the detour forwards, and returns nothing.
    let hook = unsafe { Hook::install(reply, start_reply as *const () as usize, &START_REPLY) }?;
    std::mem::forget(hook);
    natives::register("asksBeforeReply", |_| Ok(Value::Bool(true)));
    natives::register("startedReply", started_reply);
    Ok(())
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let runner = runner(image)?;
    arguments::forwards(image, runner, 4).map_err(|refusal| refusal.describe("message command runner"))?;
    let reply = locate_reply(image, runner)?;
    check_edit(image, runner)?;
    RUN.store(runner, Ordering::Release);
    natives::register("replyToMessage", |args| message_command(REPLY, args));
    natives::register("editMessage", |args| message_command(EDIT, args));
    let mut left_out = Vec::new();
    // The runner hands a forward the place it was asked from, and a new thread the kind of thing it starts at.
    match command_with(image, runner, b"message-actions") {
        Ok(kind) => {
            FORWARD.store(kind, Ordering::Relaxed);
            natives::register("forwardMessage", |args| {
                message_command(FORWARD.load(Ordering::Relaxed), args)
            });
        }
        Err(error) => left_out.push(error),
    }
    match command_with(image, runner, b"Message") {
        Ok(kind) => {
            THREAD.store(kind, Ordering::Relaxed);
            natives::register("openMessageThread", |args| {
                message_command(THREAD.load(Ordering::Relaxed), args)
            });
        }
        Err(error) => left_out.push(error),
    }
    let (steps, refused) = pane_steps::locate(image);
    left_out.extend(refused);
    let _ = STEPS.set(steps);
    if steps.set_reply.is_some() {
        natives::register("closeReply", |args| act(&args[0], Act::CloseReply));
    }
    if steps.close_editor.is_some() {
        natives::register("closeEditor", |args| act(&args[0], Act::CloseEditor));
    }
    if steps.report.is_some() {
        natives::register("reportMessage", |args| {
            let message = super::id(&args[1]).ok_or("expected a message id")?;
            act(&args[0], Act::Report(message))
        });
    }
    let asks = match ask_before_reply(image, reply) {
        Ok(()) => format!("asked at {:#x}", reply - image.base),
        Err(error) => format!("mentions left alone ({error})"),
    };
    let left_out = left_out.iter().map(|error| format!(", without one ({error})"));
    Ok(format!(
        "at {:#x}, {asks}{}",
        runner - image.base,
        left_out.collect::<String>()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Index, Pins};

    #[test]
    fn locates_the_reply_and_edit_commands() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let runner = runner(&image).expect(variable);
            arguments::forwards(&image, runner, 4)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("message command runner")));
            let reply = locate_reply(&image, runner).expect(variable);
            check_edit(&image, runner).expect(variable);
            // The Linux starter tail-calls the pane from two frames, which the argument check does not read.
            if variable == "EQUICORD_TEST_PE" {
                arguments::forwards(&image, reply, 4)
                    .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("reply starter")));
            }
            let mut pins = Pins::open(&image, "chat_pane");
            pins.pin("runner", Address(runner - image.base));
            pins.pin("reply", Address(reply - image.base));
            for (name, text) in [("forward", b"message-actions".as_slice()), ("thread", b"Message")] {
                let command = command_with(&image, runner, text).expect(variable);
                pins.pin(name, Index(command.into()));
            }
        }
    }

    #[test]
    fn a_started_reply_is_known_until_something_is_sent_in_its_channel() {
        let (first, second) = (1510000000000000003, 1510000000000000004);
        let reply = |channel, message, mention| Started {
            channel,
            guild: 0,
            message,
            mention,
        };
        started(reply(first, 5, true));
        started(reply(second, 6, true));
        started(reply(first, 7, false));
        assert_eq!(
            started_reply(&json!([first.to_string()])),
            Ok(json!({ "messageId": "7", "guildId": null, "mention": false }))
        );
        assert_eq!(take_reply(first), Some(reply(first, 7, false)));
        started(reply(first, 8, true));
        assert_ne!(started_reply(&json!([first.to_string(), true])), Ok(Value::Null));
        assert_eq!(started_reply(&json!([first.to_string()])), Ok(Value::Null));
        assert_eq!(take_reply(second), Some(reply(second, 6, true)));
    }

    #[test]
    fn a_pane_answers_only_for_the_channel_it_shows_now() {
        RUN.store(1, Ordering::Release);
        let show = |channel: u64, id: u64| {
            let cx = [0u64, id, 1, 2, 3];
            // SAFETY: `cx` is laid out as a Context.
            unsafe { remember(channel, cx.as_ptr() as usize) };
        };
        let (first, second) = (1510000000000000001, 1510000000000000002);
        show(first, 7);
        show(second, 7);
        assert_eq!(pane_of(first), None);
        assert_eq!(pane_of(second), Some([7, 1, 2, 3]));
        show(first, 8);
        assert_eq!(pane_of(first).map(|pane| pane[0]), Some(8));
        assert_eq!(pane_of(second).map(|pane| pane[0]), Some(7));
        RUN.store(0, Ordering::Release);
    }
}
