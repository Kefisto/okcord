// The buttons of an activity in the user popout. Phoenix leaves them all out when the activity is your own, before it
// looks at what they are. CustomRPC takes that test out, so you see the buttons you gave your presence there.

use std::sync::{Mutex, OnceLock, PoisonError};

use iced_x86::{Code, Instruction, Mnemonic, OpKind};

use super::locate::x86_code;
use crate::api::settings_model;
use crate::utils::image::Image;

const FILE: &[u8] = b"discord-desktop-profile-view/src/game_buttons.rs";
const NO_USER: u64 = 2;
const OWN_PATH: usize = 8;

const JNE: u8 = 0x75;
const JMP: u8 = 0xEB;

static SITE: OnceLock<usize> = OnceLock::new();

/// The `jne` past the empty list for: nobody logged in, or another user than the one whose activity it is.
fn own_test(code: &[Instruction]) -> Option<usize> {
    code.windows(4).enumerate().find_map(|(at, window)| {
        let [nobody, skip, own, other] = window else {
            return None;
        };
        let compares = |ins: &Instruction| ins.mnemonic() == Mnemonic::Cmp && ins.op0_kind() == OpKind::Memory;
        let fits = compares(nobody)
            && nobody.op1_kind() != OpKind::Register
            && nobody.immediate(1) == NO_USER
            && skip.mnemonic() == Mnemonic::Je
            && compares(own)
            && own.op1_kind() == OpKind::Register
            && own.memory_base() == nobody.memory_base()
            && own.memory_size().size() == 8
            && other.code() == Code::Jne_rel8_64
            && other.near_branch_target() == skip.near_branch_target();
        let empty = || {
            let path = code[at + 4..].iter().take(OWN_PATH);
            let mut path = path.take_while(|ins| ins.ip() < other.near_branch_target());
            path.any(|ins| {
                ins.mnemonic() == Mnemonic::Mov
                    && ins.op0_kind() == OpKind::Memory
                    && ins.memory_displacement64() == 8
                    && ins.op1_kind() != OpKind::Register
                    && ins.immediate(1) == 8
            })
        };
        (fits && empty()).then(|| other.ip() as usize)
    })
}

fn locate(image: &Image) -> Result<usize, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let sites: Vec<usize> = image
        .functions_in_file(FILE)
        .into_iter()
        .filter_map(|(start, end)| own_test(&x86_code(image, start, end)))
        .collect();
    match sites[..] {
        [site] => Ok(site),
        _ => Err(format!("the test for your own is not unique ({} matches)", sites.len())),
    }
}

fn apply() {
    // Each change of the setting comes on a thread of its own, the last one to get here writes the current value.
    static APPLYING: Mutex<()> = Mutex::new(());
    let _applying = APPLYING.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(&site) = SITE.get() else {
        return;
    };
    let show = settings_model::get_or("plugins.CustomRPC.enabled", false);
    // SAFETY: the site is the `jne rel8` the locator matched, and `jmp rel8` has the same operand.
    if !unsafe { crate::utils::sys::write_code(site, &[if show { JMP } else { JNE }]) } {
        crate::log(&format!("own activity buttons: could not write {site:#x}"));
    }
}

pub fn install(image: &Image) -> String {
    let site = match locate(image) {
        Ok(site) => site,
        Err(error) => return format!("own activity buttons: {error}"),
    };
    let _ = SITE.set(site);
    settings_model::on_change(|key| {
        if key == "plugins.CustomRPC.enabled" {
            std::thread::spawn(apply);
        }
    });
    apply();
    format!("own activity buttons: ready at {:#x}", site - image.base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_test_that_hides_your_own_buttons() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let found = locate(&image);
            println!("{variable}: {found:x?}");
            assert!(variable != "EQUICORD_TEST_PE" || found.is_ok(), "{found:?}");
            let site = found.ok();
            assert!(site.is_none_or(|site| image.read(site, 1) == Some(&[JNE][..])));
            Pins::open(&image, "own_activity_buttons").pin("test", site.map(|site| Address(site - image.base)));
        }
    }
}
