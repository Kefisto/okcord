// Newer Phoenix builds a frame out of what the last one painted. It hands whole segments of paint
// operations over and skips runs it knows to be hidden, so a cached view no longer passes insertion,
// where CSS transforms apply, and the operation list holds only the end of the frame.
// GPUI_RETAINED_OFF is Phoenix's own switch for this, a list of numbers that is read once, before
// the first frame. With the shortcuts of replay off, every operation is replayed on its own as in
// the builds before.

use std::collections::BTreeSet;

use iced_x86::{Mnemonic, OpKind};

use super::{Image, x64_function};

const SWITCH: &str = "GPUI_RETAINED_OFF";
// The switches are a u128 with the state of the lock behind it.
const LOCK_STATE: usize = size_of::<u128>();

/// Turns the shortcuts of the scene replay off. This has to run before Phoenix draws.
pub(super) fn turn_off(image: &Image, replay: usize) -> Result<(), String> {
    let shortcuts = shortcuts(image, replay)?;
    if shortcuts.is_empty() {
        return Ok(());
    }
    let list = with_shortcuts(std::env::var(SWITCH).ok(), &shortcuts);
    crate::log(&format!("surface classes: {SWITCH} set to {list}"));
    // SAFETY: hooks go in while the library loads, before Phoenix starts a thread that reads the environment.
    unsafe { std::env::set_var(SWITCH, list) };
    Ok(())
}

fn with_shortcuts(list: Option<String>, shortcuts: &BTreeSet<usize>) -> String {
    let mut numbers: Vec<_> = list
        .iter()
        .flat_map(|list| list.split(','))
        .map(|number| number.trim().to_owned())
        .filter(|number| !number.is_empty())
        .collect();
    for number in shortcuts.iter().map(usize::to_string) {
        if !numbers.contains(&number) {
            numbers.push(number);
        }
    }
    numbers.join(",")
}

/// The numbers of the switches that replay asks for, none in a build without them.
fn shortcuts(image: &Image, replay: usize) -> Result<BTreeSet<usize>, String> {
    if image.find(SWITCH.as_bytes()).is_empty() {
        return Ok(BTreeSet::new());
    }
    if image.arm64 {
        return Err(format!("{SWITCH} is not located on arm64"));
    }
    let code = x64_function(image, replay).ok_or("native paint replay not decoded")?;
    // A switch is read as `if lock.state != done { init() } bits & number`.
    let locks: BTreeSet<_> = code
        .windows(4)
        .filter_map(|ops| {
            let [state, done, init, bit] = ops else { return None };
            let register = state.op0_register();
            (state.mnemonic() == Mnemonic::Mov
                && state.is_ip_rel_memory_operand()
                && state.memory_size().size() == 4
                && done.mnemonic() == Mnemonic::Test
                && done.op0_register() == register
                && done.op1_register() == register
                && init.mnemonic() == Mnemonic::Jne
                && bit.mnemonic() == Mnemonic::Test
                && bit.is_ip_rel_memory_operand())
            .then(|| (state.ip_rel_memory_address() as usize).checked_sub(LOCK_STATE))?
        })
        .collect();
    let [switches] = locks.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!("{SWITCH} not unique in replay ({} matches)", locks.len()));
    };
    if !code.iter().any(|ins| {
        ins.mnemonic() == Mnemonic::Lea
            && ins.is_ip_rel_memory_operand()
            && ins.ip_rel_memory_address() as usize == switches
    }) {
        return Err(format!("{SWITCH} is not initialized by replay"));
    }
    Ok(code
        .iter()
        .filter(|ins| {
            ins.mnemonic() == Mnemonic::Test
                && ins.is_ip_rel_memory_operand()
                && ins.memory_size().size() == 1
                && ins.op1_kind() == OpKind::Immediate8
        })
        .filter_map(|ins| {
            let byte = (ins.ip_rel_memory_address() as usize).checked_sub(switches)?;
            (byte < LOCK_STATE).then_some((byte, ins.immediate8()))
        })
        .flat_map(|(byte, bits)| {
            (0..8)
                .filter(move |bit| bits & (1 << bit) != 0)
                .map(move |bit| byte * 8 + bit)
        })
        .collect())
}

#[test]
fn the_shortcuts_join_the_list_that_is_already_set() {
    let shortcuts = BTreeSet::from([13, 21]);
    assert_eq!(with_shortcuts(None, &shortcuts), "13,21");
    assert_eq!(with_shortcuts(Some(" 21, 4,".to_owned()), &shortcuts), "21,4,13");
}

#[test]
fn replay_shortcuts_are_found_where_phoenix_can_switch_them_off() {
    use super::Replay;
    use crate::utils::pins::{Id, Pins};
    for fixture in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let replay = Replay::locate(&image).unwrap_or_else(|| panic!("{fixture}: native paint replay unavailable"));
        let shortcuts = shortcuts(&image, replay.entry).unwrap_or_else(|error| panic!("{fixture}: {error}"));
        assert_eq!(
            shortcuts.is_empty(),
            image.find(SWITCH.as_bytes()).is_empty(),
            "{fixture}: replay shortcuts"
        );
        let mut pins = Pins::open(&image, "surface.replay_shortcuts");
        for (index, number) in shortcuts.into_iter().enumerate() {
            pins.pin(&format!("shortcut_{index}"), Id(number));
        }
    }
}
