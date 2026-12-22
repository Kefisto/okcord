// Phoenix fades and scales a settings layer in when it opens and out when it closes, and fades in its sidebar. A layer
// made without motion skips the spring. BetterSettings sends every layer that is not a modal down that way.
// The three branches are the ones Phoecord patches (GPL-3, phoecord-sigs/src/locate/settings_fade.rs).

use iced_x86::{Code, Instruction, Mnemonic, OpKind, Register};

use super::locate::x86_code;
use crate::api::settings_model;
use crate::utils::image::Image;

const SIDEBAR_FADE: &[u8] = b"standard-sidebar-view-fade";
const APPEAR: &[u8] = b"layer-appear";
// How far the code after a spring's call and the arguments before it reach.
const AFTER_CALL: usize = 0x10;
const ARGUMENTS: usize = 0x20;
// How many instructions lie between the sidebar's gate and the id of its fade.
const GATE: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Branch {
    at: usize,
    to: usize,
}

struct Found {
    open: Branch,
    close: Branch,
    sidebar: usize,
}

fn loads(image: &Image, id: &[u8]) -> Vec<usize> {
    let mut sites: Vec<usize> = image
        .find(id)
        .into_iter()
        .flat_map(|text| image.lea_refs(text))
        .collect();
    sites.sort_unstable();
    sites.dedup();
    sites
}

fn target(ins: &Instruction) -> Option<usize> {
    (ins.op0_kind() == OpKind::NearBranch64).then(|| ins.near_branch64() as usize)
}

fn at(ins: &Instruction) -> usize {
    ins.ip() as usize
}

fn leaves(ins: &Instruction) -> bool {
    ins.is_call_near() || ins.is_jcc_short_or_near() || ins.is_jmp_short_or_near() || ins.mnemonic() == Mnemonic::Ret
}

// The byte of the frame a `cmp` tests against zero.
fn tested(ins: &Instruction) -> Option<(Register, u64)> {
    (ins.code() == Code::Cmp_rm8_imm8 && ins.op0_kind() == OpKind::Memory && ins.immediate8() == 0)
        .then(|| (ins.memory_base(), ins.memory_displacement64()))
}

fn one<T>(mut all: Vec<T>, what: &str) -> Result<T, String> {
    match all.len() {
        1 => Ok(all.remove(0)),
        count => Err(format!("{count} {what}, expected 1")),
    }
}

// The branch into the spring's call at `call` and where the same layer goes without motion.
fn motion(code: &[Instruction], call: usize) -> Result<(Branch, (Register, u64)), String> {
    let mut still = Vec::new();
    for (n, pair) in code.windows(2).enumerate() {
        let (Some(flag), Some(animated)) = (tested(&pair[0]), target(&pair[1])) else {
            continue;
        };
        if pair[1].mnemonic() != Mnemonic::Je || animated > call || at(&pair[1]) > call {
            continue;
        }
        let Some(out) = code[n + 2..].iter().find(|ins| leaves(ins)) else {
            continue;
        };
        if out.is_jmp_short_or_near()
            && target(out).is_some_and(|to| to > call && to <= call + AFTER_CALL)
            && let Some(block) = code.get(n + 2)
        {
            still.push((at(block), flag));
        }
    }
    let (to, flag) = one(still, "ways past a layer's spring")?;
    let entries = code
        .iter()
        .filter(|ins| ins.mnemonic() == Mnemonic::Je)
        .filter(|ins| {
            target(ins).is_some_and(|entry| {
                entry <= call
                    && call - entry <= ARGUMENTS
                    && code
                        .iter()
                        .filter(|ins| (entry..call).contains(&at(ins)))
                        .all(|ins| !leaves(ins))
                    && code.iter().any(|ins| at(ins) == entry)
            })
        })
        .map(|ins| Branch { at: at(ins), to })
        .collect();
    Ok((one(entries, "branches into a layer's spring")?, flag))
}

fn sidebar(code: &[Instruction], id: usize) -> Result<usize, String> {
    let end = code
        .iter()
        .position(|ins| at(ins) == id)
        .ok_or("the sidebar's fade is not decoded")?;
    let gates = (end.saturating_sub(GATE).max(2)..end)
        .filter(|&n| {
            let (test, je) = (&code[n - 1], &code[n]);
            let asked = code[n.saturating_sub(4)..n - 1].iter().any(Instruction::is_call_near);
            let past = target(je).and_then(|to| {
                let block = code.iter().position(|ins| at(ins) == to)?;
                code[block..].iter().take(2).find(|ins| ins.is_jmp_short_or_near())
            });
            asked
                && test.mnemonic() == Mnemonic::Test
                && test.op0_register() == Register::AL
                && test.op1_register() == Register::AL
                && je.mnemonic() == Mnemonic::Je
                && past.and_then(target).is_some_and(|to| to > id)
        })
        .map(|n| at(&code[n]))
        .collect();
    one(gates, "gates of the sidebar's fade")
}

fn locate(image: &Image) -> Result<Found, String> {
    let id = one(loads(image, SIDEBAR_FADE), "sidebar fades")?;
    let mut springs: Vec<usize> = loads(image, APPEAR)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect();
    springs.dedup();
    let spring = one(springs, "layer springs")?;
    let (start, end) = image
        .function_bounds(id)
        .ok_or("the layer host's render has no bounds")?;
    let code = x86_code(image, start, end);
    let calls: Vec<usize> = code
        .iter()
        .filter(|ins| ins.is_call_near() && target(ins) == Some(spring))
        .map(at)
        .collect();
    let &[opens, closes] = &calls[..] else {
        return Err(format!("{} calls of the layer spring, expected 2", calls.len()));
    };
    let ((open, open_flag), (close, close_flag)) = (motion(&code, opens)?, motion(&code, closes)?);
    if open_flag != close_flag {
        return Err("opening and closing a layer ask different flags".to_owned());
    }
    Ok(Found {
        open,
        close,
        sidebar: sidebar(&code, id)?,
    })
}

// The bytes that send the `je` at `branch.at` to `branch.to`.
fn retarget(image: &Image, branch: Branch) -> Result<(usize, Vec<u8>), String> {
    let far = "the still layer is out of the branch's reach";
    match image.read(branch.at, 2) {
        Some([0x74, _]) => {
            let by = branch.to as i64 - (branch.at as i64 + 2);
            Ok((branch.at + 1, vec![i8::try_from(by).map_err(|_| far)? as u8]))
        }
        Some([0x0F, 0x84]) => {
            let by = branch.to as i64 - (branch.at as i64 + 6);
            Ok((
                branch.at + 2,
                i32::try_from(by).map_err(|_| far)?.to_le_bytes().to_vec(),
            ))
        }
        _ => Err("a layer's branch is no je".to_owned()),
    }
}

fn patches(image: &Image, found: &Found) -> Result<[(usize, Vec<u8>); 3], String> {
    let sidebar = match image.read(found.sidebar, 2) {
        Some([0x74, _]) => vec![0xEB],
        // `nop` and `jmp rel32`, which keeps the displacement where it is.
        Some([0x0F, 0x84]) => vec![0x90, 0xE9],
        _ => return Err("the sidebar's gate is no je".to_owned()),
    };
    Ok([
        retarget(image, found.open)?,
        retarget(image, found.close)?,
        (found.sidebar, sidebar),
    ])
}

pub fn install(image: &Image) -> String {
    if !settings_model::get_or("plugins.BetterSettings.enabled", false)
        || !settings_model::get_or("plugins.BetterSettings.disableFade", true)
    {
        return "BetterSettings: the settings fade stays".to_owned();
    }
    match locate(image).and_then(|found| patches(image, &found)) {
        Ok(patches) => {
            // SAFETY: each patch rewrites the displacement or the opcode of a `je` the locator decoded, before the
            // window is drawn.
            let written = patches
                .iter()
                .all(|(site, bytes)| unsafe { crate::utils::sys::write_code(*site, bytes) });
            if written {
                "BetterSettings: the settings fade is off".to_owned()
            } else {
                "BetterSettings: the settings fade could not be written".to_owned()
            }
        }
        Err(err) => format!("BetterSettings: {err}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn locates_the_settings_fade() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).inspect_err(|error| println!("{variable}: {error}"));
            let found = found.ok();
            let at = |site: usize| Address(site - image.base);
            let mut pins = Pins::open(&image, "better_settings");
            pins.pin("open", found.as_ref().map(|found| at(found.open.at)));
            pins.pin("close", found.as_ref().map(|found| at(found.close.at)));
            pins.pin("sidebar", found.as_ref().map(|found| at(found.sidebar)));
            if let Some(found) = &found {
                for (site, bytes) in super::patches(&image, found).unwrap() {
                    println!("{variable}: {:#x} {bytes:02x?}", site - image.base);
                }
            }
        }
    }
}
