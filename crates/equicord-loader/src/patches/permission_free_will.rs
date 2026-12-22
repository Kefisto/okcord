// Before a channel's permission change is kept, Phoenix asks whether it takes a permission from the user and whether it
// leaves too few default channels for onboarding, and opens a dialog in place of the change when it does. Deleting a
// channel asks the second question too. PermissionFreeWill takes the way without a dialog at each of the three. Making a
// channel private and saving ask the second question in the request itself, which stays.

use std::collections::VecDeque;

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind};

use super::locate::x86_code;
use crate::api::settings_model;
use crate::utils::image::Image;

const LOCKOUT: &[u8] = b"channel-permission-lockout";
const ONBOARDING: &[u8] = b"onboarding-block";
const DELETE: &[u8] = b"src/delete_channel.rs";
// A dialog is built in a closure, which is handed to the workspace and then to the window by closures of their own.
const MOST_HOPS: usize = 10;
const MOST_FUNCTIONS: usize = 40;
// The slots of a boxed closure's table that call it come after its drop, size and alignment.
const CALLS: [usize; 3] = [0x18, 0x20, 0x28];
const MOST_CAPTURED: u64 = 0x4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    // The branch leads to the dialog and must not be taken.
    Never(usize),
    // The branch leads around the dialog and must be taken.
    Always(usize),
}

impl Way {
    fn at(self) -> usize {
        match self {
            Way::Never(at) | Way::Always(at) => at,
        }
    }
}

struct Found {
    lockout: Way,
    onboarding: Way,
    delete: Way,
}

fn at(ins: &Instruction) -> usize {
    ins.ip() as usize
}

fn target(ins: &Instruction) -> Option<usize> {
    (ins.op0_kind() == OpKind::NearBranch64).then(|| ins.near_branch64() as usize)
}

fn one<T: PartialEq>(mut all: Vec<T>, what: &str) -> Result<T, String> {
    all.dedup();
    match all.len() {
        1 => Ok(all.remove(0)),
        count => Err(format!("{count} {what}, expected 1")),
    }
}

fn dialog(image: &Image, id: &[u8]) -> Result<usize, String> {
    let mut functions: Vec<usize> = image
        .find(id)
        .into_iter()
        .chain(image.literal_slice_refs(id))
        .flat_map(|text| image.lea_refs(text))
        .filter_map(|site| image.function_start(site))
        .collect();
    functions.sort_unstable();
    one(functions, &format!("dialogs named {}", String::from_utf8_lossy(id)))
}

fn closure_tables(image: &Image, function: usize) -> impl Iterator<Item = usize> {
    image.pointer_refs(function).into_iter().flat_map(move |slot| {
        CALLS.into_iter().filter_map(move |call| {
            let table = slot.checked_sub(call)?;
            let size = image.read_uint(table + 8, 8)? as u64;
            let align = image.read_uint(table + 16, 8)?;
            (size <= MOST_CAPTURED && align.is_power_of_two() && align <= 16).then_some(table)
        })
    })
}

// Follows a dialog up to the functions that decide on it: `decided` tells what a function decides, given where it calls
// or hands on the next one. The search does not go past those.
fn deciders<T>(image: &Image, dialog: usize, decided: impl Fn(usize, usize) -> Option<T>) -> Vec<T> {
    let mut queue = VecDeque::from([(dialog, 0)]);
    let (mut seen, mut found) = (vec![dialog], Vec::new());
    while let Some((function, hops)) = queue.pop_front() {
        let mut sites = image.callers(function);
        for table in closure_tables(image, function) {
            sites.extend(image.lea_refs(table));
        }
        for site in sites {
            // A closure's stub has no unwind entry, its table names where it starts.
            let user = image.function_start(site).unwrap_or(site & !0xF);
            if let Some(decision) = decided(user, site) {
                found.push(decision);
            } else if !seen.contains(&user) {
                seen.push(user);
                if hops < MOST_HOPS && seen.len() < MOST_FUNCTIONS {
                    queue.push_back((user, hops + 1));
                }
            }
        }
    }
    found
}

fn straight(code: &[Instruction], from: usize, to: usize) -> bool {
    let mut met = false;
    for ins in code.iter().filter(|ins| (from..to).contains(&at(ins))) {
        met |= at(ins) == from;
        if !matches!(ins.flow_control(), FlowControl::Next | FlowControl::Call) {
            return false;
        }
    }
    met
}

// The one branch after a test `asks` knows that decides whether the code at `site` runs.
fn decides(code: &[Instruction], site: usize, asks: impl Fn(&[Instruction]) -> bool) -> Result<Way, String> {
    let ways = code
        .iter()
        .enumerate()
        .filter(|(n, ins)| ins.is_jcc_short_or_near() && asks(&code[..*n]))
        .filter_map(|(n, ins)| {
            let to = target(ins)?;
            if to <= site && straight(code, to, site) {
                Some(Way::Never(at(ins)))
            } else if to > site && straight(code, at(code.get(n + 1)?), site) {
                Some(Way::Always(at(ins)))
            } else {
                None
            }
        })
        .collect();
    one(ways, "branches that decide on a dialog")
}

fn same_register(ins: &Instruction, size: usize) -> bool {
    ins.mnemonic() == Mnemonic::Test
        && ins.op0_kind() == OpKind::Register
        && ins.op1_kind() == OpKind::Register
        && ins.op0_register().size() == size
}

// `wanted & !held`: the permissions the change takes from the user.
fn asks_for_missing(before: &[Instruction]) -> bool {
    let [.., not, test] = before else {
        return false;
    };
    not.mnemonic() == Mnemonic::Not
        && same_register(test, 8)
        && [test.op0_register(), test.op1_register()].contains(&not.op0_register())
}

fn asks_flag(before: &[Instruction]) -> bool {
    matches!(before, [.., test] if same_register(test, 1) && test.op0_register() == test.op1_register())
}

// The kind of channel onboarding would miss, 255 when it misses none.
fn asks_kind(before: &[Instruction]) -> bool {
    matches!(before, [.., cmp] if cmp.mnemonic() == Mnemonic::Cmp
        && cmp.op0_kind() == OpKind::Register
        && cmp.op0_register().size() == 1
        && cmp.op1_kind() == OpKind::Immediate8
        && cmp.immediate8() == 0xFF)
}

fn code_of(image: &Image, function: usize) -> Vec<Instruction> {
    image
        .function_bounds(function)
        .map(|(start, end)| x86_code(image, start, end))
        .unwrap_or_default()
}

fn locate(image: &Image) -> Result<Found, String> {
    let (lockout, onboarding) = (dialog(image, LOCKOUT)?, dialog(image, ONBOARDING)?);
    let changes = deciders(image, lockout, |function, site| {
        let way = decides(&code_of(image, function), site, asks_for_missing).ok()?;
        Some((function, way))
    });
    let (change, lockout) = one(changes, "functions that keep a permission change")?;
    let deletes = image.functions_in_file(DELETE);
    let blocks = deciders(image, onboarding, |function, site| {
        if function == change {
            Some((true, decides(&code_of(image, function), site, asks_flag)))
        } else if deletes.iter().any(|&(start, _)| start == function) {
            Some((false, decides(&code_of(image, function), site, asks_kind)))
        } else {
            None
        }
    });
    let (mut changed, mut deleted) = (Vec::new(), Vec::new());
    for (is_change, way) in blocks {
        if is_change { &mut changed } else { &mut deleted }.push(way?);
    }
    Ok(Found {
        lockout,
        onboarding: one(changed, "onboarding dialogs of a permission change")?,
        delete: one(deleted, "onboarding dialogs of a deleted channel")?,
    })
}

fn patch(image: &Image, way: Way) -> Result<Vec<u8>, String> {
    let bytes = image.read(way.at(), 2).ok_or("a branch cannot be read")?;
    let short = bytes[0] & 0xF0 == 0x70;
    if !short && !(bytes[0] == 0x0F && bytes[1] & 0xF0 == 0x80) {
        return Err(format!("{bytes:02x?} is no conditional branch"));
    }
    Ok(match (way, short) {
        (Way::Never(_), true) => vec![0x66, 0x90],
        (Way::Never(_), false) => vec![0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
        (Way::Always(_), true) => vec![0xEB],
        // `nop` and `jmp rel32`, which keeps the displacement where it is.
        (Way::Always(_), false) => vec![0x90, 0xE9],
    })
}

pub fn install(image: &Image) -> String {
    let on = |setting: &str| settings_model::get_or(&format!("plugins.PermissionFreeWill.{setting}"), true);
    if !settings_model::get_or("plugins.PermissionFreeWill.enabled", false) {
        return "PermissionFreeWill: off".to_owned();
    }
    let found = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("PermissionFreeWill: {err}"),
    };
    let mut ways = Vec::new();
    if on("lockout") {
        ways.push(found.lockout);
    }
    if on("onboarding") {
        ways.extend([found.onboarding, found.delete]);
    }
    let patches: Result<Vec<_>, String> = ways.iter().map(|&way| Ok((way.at(), patch(image, way)?))).collect();
    match patches {
        Ok(patches) => {
            // SAFETY: each patch rewrites the opcode of one conditional branch the locator decoded, before any window
            // is open.
            let written = patches
                .iter()
                .filter(|(site, bytes)| unsafe { crate::utils::sys::write_code(*site, bytes) })
                .count();
            format!("PermissionFreeWill: {written} of {} checks are off", patches.len())
        }
        Err(err) => format!("PermissionFreeWill: {err}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_permission_checks() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).inspect_err(|error| println!("{variable}: {error}"));
            let found = found.ok();
            let mut pins = Pins::open(&image, "permission_free_will");
            for (name, way) in [
                ("lockout", found.as_ref().map(|found| found.lockout)),
                ("onboarding", found.as_ref().map(|found| found.onboarding)),
                ("delete", found.as_ref().map(|found| found.delete)),
            ] {
                pins.pin(name, way.map(|way| Address(way.at() - image.base)));
                if let Some(way) = way {
                    println!(
                        "{variable}: {name} {way:x?} {:02x?}",
                        super::patch(&image, way).unwrap()
                    );
                }
            }
        }
    }
}
