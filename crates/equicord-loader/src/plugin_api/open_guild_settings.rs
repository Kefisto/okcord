// Opens a server's settings at the Roles page for a plugin. Phoenix has one function for that which takes the action
// `guild_settings::OpenGuildSettings`, the workspace, the window and a context.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use serde_json::Value;

use super::extensions::is_snowflake;
use crate::components::gpui::Gpui;
use crate::patches::locate::{functions_referencing, x86_code, x86_has_immediate};
use crate::patches::open_channel;
use crate::plugins::natives;
use crate::utils::arguments::forwards;
use crate::utils::flow;
use crate::utils::image::{Callees, Image};

const NAME: &[u8] = b"guild_settings::OpenGuildSettings";
const ID_SIZE: usize = 16;
/// The action's `to` for a page, the page behind it and the server.
const PAGE: u64 = 3;
const PAGE_AT: u32 = 8;
const GUILD_AT: u32 = 0x60;
const ARGUMENTS: usize = 4;

static TARGETS: OnceLock<Targets> = OnceLock::new();
static WAITING: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Targets {
    open: usize,
    roles_page: u8,
}

#[repr(C)]
struct OpenGuildSettings {
    to: u64,
    page: u64,
    rest: [u64; 10],
    guild: u64,
}

struct Opening {
    guild: u64,
    window: *mut c_void,
}

unsafe extern "C-unwind" fn in_workspace(
    opening: *const Opening,
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let Some(targets) = TARGETS.get() else { return };
    // SAFETY: the opening outlives the update that runs this. Phoenix's opener borrows the action and takes the
    // workspace, its window and its context, and a page in an action owns nothing.
    unsafe {
        let Opening { guild, window } = opening.read();
        let action = OpenGuildSettings {
            to: PAGE,
            page: u64::from(targets.roles_page),
            rest: [0; 10],
            guild,
        };
        let mut context = open_channel::workspace_context(app);
        let open: extern "C-unwind" fn(*mut c_void, *const OpenGuildSettings, *mut c_void, *mut [u64; 5]) =
            std::mem::transmute(targets.open);
        open(workspace, &action, window, &mut context);
    }
}

/// Runs on an input event of a window, which is when Phoenix hands one out.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn run_pending(window: *mut c_void, app: *mut c_void) {
    if WAITING.load(Ordering::Acquire) == 0 || window as usize != Gpui::main_window() {
        return;
    }
    let guild = WAITING.swap(0, Ordering::AcqRel);
    if guild != 0 && !open_channel::in_workspace_with(app, &Opening { guild, window }, in_workspace) {
        crate::log("open_guild_settings: Phoenix has no workspace yet");
    }
}

fn only<T: Copy>(found: &[T], what: &str) -> Result<T, String> {
    match found {
        [one] => Ok(*one),
        _ => Err(format!("{what} not unique ({} matches)", found.len())),
    }
}

/// Where the 16 bytes of the action's `TypeId` are, next to its name in the list of actions.
fn action_id(image: &Image) -> Result<Vec<u8>, String> {
    const REACH: usize = 0x40;
    let mut ids = Vec::new();
    for site in image.find(NAME).into_iter().flat_map(|name| image.lea_refs(name)) {
        // The function has no calls, so Windows keeps no bounds for it.
        let mut code = x86_code(image, site, site + REACH);
        code.truncate(
            code.iter()
                .position(|ins| ins.mnemonic() == Mnemonic::Ret)
                .unwrap_or(code.len()),
        );
        if !code.iter().any(|ins| x86_has_immediate(ins, NAME.len() as u64)) {
            continue;
        }
        ids.extend(
            code.iter()
                .filter(|ins| ins.op0_register().is_xmm() && ins.is_ip_rel_memory_operand())
                .filter_map(|ins| Some(image.read(ins.memory_displacement64() as usize, ID_SIZE)?.to_vec())),
        );
    }
    ids.sort();
    ids.dedup();
    match &mut ids[..] {
        [id] => Ok(std::mem::take(id)),
        _ => Err(format!("id of the settings action unclear ({} matches)", ids.len())),
    }
}

/// Whether the action is read as `OpenGuildSettings` lays it out: a page is one byte behind the kind 3.
fn reads_a_page(image: &Image, function: usize) -> bool {
    let Some((start, end)) = image.function_bounds(function) else {
        return false;
    };
    let code: Vec<Instruction> = x86_code(image, start, end)
        .into_iter()
        .filter(|ins| ins.mnemonic() != Mnemonic::Nop)
        .collect();
    let field = |ins: &Instruction, at: u32| {
        ins.op1_kind() == OpKind::Memory
            && ins.memory_displacement64() == u64::from(at)
            && ins.memory_index() == Register::None
            && !matches!(ins.memory_base(), Register::RSP | Register::RBP | Register::RIP)
    };
    code.windows(2).any(|pair| {
        let [load, kind] = pair else { return false };
        field(load, PAGE_AT)
            && load.op0_register().size() == 1
            && x86_has_immediate(kind, PAGE)
            && kind.mnemonic() == Mnemonic::Mov
            && code.iter().any(|ins| {
                field(ins, GUILD_AT) && ins.memory_base() == load.memory_base() && ins.op0_register().size() == 8
            })
    })
}

/// The function that looks the opener up and calls it.
fn locate_open(image: &Image) -> Result<usize, String> {
    const LISTENER_COLUMN: u32 = 52;
    const CALLS: std::ops::Range<usize> = 3..6;
    let id = action_id(image)?;
    // Phoenix listens for every action in a function of its own, which knows its action by this id.
    let listeners = image
        .functions_at_column(b"gpui/src/elements/div.rs", LISTENER_COLUMN)
        .into_iter()
        .filter(|&(start, end)| {
            flow::references(image, start, end)
                .into_iter()
                .any(|(_, target)| image.read(target, ID_SIZE) == Some(&id[..]))
        })
        .map(|(start, _)| start)
        .collect::<Vec<_>>();
    let listener = only(&listeners, "listener of the settings action")?;
    if !reads_a_page(image, listener) {
        return Err("the settings action has another layout".to_owned());
    }
    // What registers it looks the opener up first, to hand it to the listener.
    let mut opens = Vec::new();
    let registers = image
        .pointer_refs(listener)
        .into_iter()
        .flat_map(|slot| CALLS.map(move |call| slot - call * 8))
        .flat_map(|vtable| image.lea_refs(vtable))
        .filter_map(|site| image.function_start(site));
    for registers in registers {
        let Some(&lookup) = image.callees(registers, Callees::CALLS).first() else {
            continue;
        };
        let lookup = behind_jump(image, lookup);
        opens.extend(
            image
                .callers(lookup)
                .into_iter()
                .filter_map(|site| image.function_bounds(site))
                .filter(|&(start, end)| start != registers && ends_in_the_opener(image, start, end))
                .map(|(start, _)| start),
        );
    }
    opens.sort_unstable();
    opens.dedup();
    only(&opens, "opener of the server settings")
}

/// The linker can put a lone jump in front of a function, which it keeps no bounds for.
fn behind_jump(image: &Image, function: usize) -> usize {
    const LONGEST: usize = 15;
    x86_code(image, function, function + LONGEST)
        .first()
        .filter(|ins| ins.is_jmp_short_or_near())
        .map_or(function, |ins| ins.near_branch_target() as usize)
}

/// Whether the function calls once and hands its own arguments on to what that returned.
fn ends_in_the_opener(image: &Image, start: usize, end: usize) -> bool {
    let code = x86_code(image, start, end);
    let calls = code.iter().filter(|ins| ins.mnemonic() == Mnemonic::Call).count();
    let jumps = code
        .iter()
        .any(|ins| ins.is_jmp_near_indirect() || ins.is_call_near_indirect());
    jumps && calls <= 2 && end - start < 0x100
}

/// The number of the Roles page, from the function that names every page.
fn locate_roles_page(image: &Image) -> Result<u8, String> {
    const PAGES: usize = 0x40;
    const ROLES: &[u8] = b"ROLES";
    let names: Vec<usize> = functions_referencing(image, b"ENGAGEMENT")
        .intersection(&functions_referencing(image, b"BOOST_PERKS"))
        .copied()
        .filter(|name| functions_referencing(image, ROLES).contains(name))
        .collect();
    let (start, end) = image
        .function_bounds(only(&names, "names of the settings pages")?)
        .ok_or("the names of the settings pages have no bounds")?;
    let mut pages = Vec::new();
    let addresses = flow::addresses(image, start, end);
    for &(_, table) in &addresses {
        let arm = |page: usize| {
            let to = image.read_uint(table + page * 4, 4)? as u32 as i32;
            let to = table.checked_add_signed(to as isize)?;
            (start..end).contains(&to).then_some(to)
        };
        // The first page is a branch into the function as well, which text and constants are not.
        if arm(0).is_none() || arm(1).is_none() {
            continue;
        }
        pages.extend(
            (0..PAGES)
                .map_while(|page| Some((page, arm(page)?)))
                .filter_map(|(page, to)| {
                    let &(_, name) = addresses.iter().find(|&&(site, _)| site == to)?;
                    let length = x86_code(image, to, end)
                        .iter()
                        .take(3)
                        .any(|ins| ins.is_jmp_short_or_near() || x86_has_immediate(ins, ROLES.len() as u64));
                    (image.read(name, ROLES.len()) == Some(ROLES) && length).then_some(page as u8)
                }),
        );
    }
    // ROLE_SUBSCRIPTIONS does not start with the same letters, so only the page itself is left.
    only(&pages, "the Roles page")
}

fn locate(image: &Image) -> Result<Targets, String> {
    let targets = Targets {
        open: locate_open(image)?,
        roles_page: locate_roles_page(image)?,
    };
    forwards(image, targets.open, ARGUMENTS).map_err(|refusal| refusal.describe("opener of the server settings"))?;
    Ok(targets)
}

pub fn install(image: &Image) -> String {
    if image.arm64 {
        return "open_guild_settings: not located on arm64".to_owned();
    }
    if open_channel::update_entity().is_none() {
        return "open_guild_settings: off, the workspace update was not found".to_owned();
    }
    let targets = match locate(image) {
        Ok(targets) => targets,
        Err(error) => return format!("open_guild_settings: off ({error})"),
    };
    let _ = TARGETS.set(targets);
    natives::register("openRoleSettings", |args| {
        let guild = args[0]
            .as_str()
            .and_then(|id| id.parse().ok())
            .filter(|&id| is_snowflake(id))
            .ok_or("openRoleSettings: argument 1 is not a Discord id")?;
        WAITING.store(guild, Ordering::Release);
        Ok(Value::Bool(true))
    });
    format!(
        "open_guild_settings: opener at {:#x}, Roles is page {}",
        targets.open - image.base,
        targets.roles_page
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_opener_of_the_server_settings() {
        const { assert!(size_of::<OpenGuildSettings>() == GUILD_AT as usize + 8) };
        for variable in ["EQUICORD_TEST_PE"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let targets = locate(&image).expect(variable);
            assert_eq!(targets.roles_page, 4, "{variable}");
            Pins::open(&image, "open_guild_settings").pin("open", Address(targets.open - image.base));
        }
    }
}
