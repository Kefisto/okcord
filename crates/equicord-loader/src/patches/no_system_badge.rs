// Phoenix shows its unread badge outside its window in two places: the overlay on its taskbar button, set through one
// wrapper of `ITaskbarList3::SetOverlayIcon`, and the tray icon, whose picture one function picks by a state byte. With
// NoSystemBadge the wrapper gets no icon, which clears the overlay, and the unread state becomes the plain one.
// PhoeCord (GPL-3.0-or-later) found both, see its locate/system_badge.rs and hooks/no_system_badge.rs.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use iced_x86::{Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, x86_body, x86_entry};
use crate::api::settings_model;
use crate::utils::flow;
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image, Survivors, choose};
use crate::utils::ops::{self, Op};

const ENABLED: &str = "plugins.NoSystemBadge.enabled";
// {EA1AFB91-9E28-4B86-90E9-9E9F8A5EEFAF}, as it is stored.
const TASKBAR_LIST3: [u8; 16] = [
    0x91, 0xfb, 0x1a, 0xea, 0x28, 0x9e, 0x86, 0x4b, 0x90, 0xe9, 0x9e, 0x9f, 0x8a, 0x5e, 0xef, 0xaf,
];
const IID_TASKBAR_LIST3: Guid = Guid(
    0xea1afb91,
    0x9e28,
    0x4b86,
    [0x90, 0xe9, 0x9e, 0x9f, 0x8a, 0x5e, 0xef, 0xaf],
);
const TASKBAR_LIST: Guid = Guid(
    0x56fdf344,
    0xfd6d,
    0x11d0,
    [0x95, 0x8a, 0x00, 0x60, 0x97, 0xc9, 0xa0, 0x90],
);
const RELEASE: usize = 2;
const HR_INIT: usize = 3;
const SET_OVERLAY_ICON: usize = 18;
const WRAPPER_MOST_BYTES: usize = 0x100;
const TRAY: [&[u8]; 6] = [
    b"tray.png",
    b"tray-unread.png",
    b"tray-connected.png",
    b"tray-speaking.png",
    b"tray-muted.png",
    b"tray-deafened.png",
];

static ON: AtomicU8 = AtomicU8::new(0);
static UNREAD: AtomicU8 = AtomicU8::new(u8::MAX);
static PLAIN: AtomicU8 = AtomicU8::new(u8::MAX);
static OVERLAY_TRAMP: AtomicUsize = AtomicUsize::new(0);
static TRAY_TRAMP: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

#[derive(Debug, Clone, Copy, PartialEq)]
struct TrayPicker {
    at: usize,
    plain: u8,
    unread: u8,
}

// One getter keeps the interface, the only function with its IID. What its callers hand it to and what calls the slot
// is the wrapper.
fn locate_overlay(image: &Image) -> Result<usize, String> {
    let getters = functions_referencing(image, &TASKBAR_LIST3);
    let candidates: BTreeSet<usize> = getters
        .iter()
        .flat_map(|&getter| image.callers(getter))
        .filter_map(|site| image.function_start(site))
        .flat_map(|caller| image.callees(caller, Callees::CALLS))
        .filter(|callee| !getters.contains(callee))
        .collect();
    choose(candidates, Survivors::One, |wrapper| {
        let (start, end) = image.function_bounds(wrapper).ok_or("no bounds")?;
        let slot = (SET_OVERLAY_ICON * 8) as i64;
        let reads_slot = end - start <= WRAPPER_MOST_BYTES
            && ops::code(image, start, end).iter().any(
                |insn| matches!(insn.op, Op::Load { mem, size: 8, .. } if mem.base.is_some() && mem.offset == slot),
            );
        if !reads_slot {
            return Err(format!("{:#x} calls no SetOverlayIcon", wrapper - image.base));
        }
        x86_entry(image, wrapper, 4)
    })
    .named("SetOverlayIcon wrapper")
}

// The picker writes the six names into a table on its stack, in the order of the states, and indexes it with its second
// argument.
fn locate_tray(image: &Image) -> Result<TrayPicker, String> {
    let names = TRAY.map(|name| image.find(name));
    let pickers = functions_referencing(image, TRAY[1]);
    choose(pickers, Survivors::One, |picker| {
        let ((start, end), code) = x86_body(image, picker).ok_or("no bounds")?;
        let order: Vec<usize> = flow::addresses(image, start, end)
            .into_iter()
            .filter_map(|(_, target)| names.iter().position(|found| found.contains(&target)))
            .collect();
        let mut sorted = order.clone();
        sorted.sort_unstable();
        if sorted != [0, 1, 2, 3, 4, 5] {
            return Err(format!("{:#x} loads {} pictures", picker - image.base, order.len()));
        }
        let state = code
            .iter()
            .find(|ins| {
                (0..ins.op_count()).any(|op| {
                    ins.op_kind(op) == OpKind::Register && ins.op_register(op).full_register() == Register::RDX
                })
            })
            .is_some_and(|ins| ins.mnemonic() == Mnemonic::Movzx && ins.op1_register() == Register::DL);
        if !state {
            return Err(format!(
                "{:#x} does not index with its second argument",
                picker - image.base
            ));
        }
        let at = |name: usize| order.iter().position(|&other| other == name).map(|state| state as u8);
        Ok(TrayPicker {
            at: picker,
            plain: at(0).ok_or("no plain picture")?,
            unread: at(1).ok_or("no unread picture")?,
        })
    })
    .named("tray picture picker")
}

// ASM: clears the icon argument while the plugin is on, everything else reaches the wrapper as it came. Its answer comes
// back in rax and rdx, so this must not return itself.
#[unsafe(naked)]
unsafe extern "C" fn overlay_entry() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {on}], 0",
        "je 2f",
        "xor r8d, r8d",
        "2:",
        "jmp qword ptr [rip + {original}]",
        on = sym ON,
        original = sym OVERLAY_TRAMP,
    );
}

// ASM: turns the unread state into the plain one while the plugin is on.
#[unsafe(naked)]
unsafe extern "C" fn tray_entry() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {on}], 0",
        "je 2f",
        "cmp dl, byte ptr [rip + {unread}]",
        "jne 2f",
        "mov dl, byte ptr [rip + {plain}]",
        "2:",
        "jmp qword ptr [rip + {original}]",
        on = sym ON,
        unread = sym UNREAD,
        plain = sym PLAIN,
        original = sym TRAY_TRAMP,
    );
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        class: *const Guid,
        outer: *mut c_void,
        context: u32,
        interface: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(visit: extern "system" fn(*mut c_void, isize) -> i32, data: isize) -> i32;
    fn GetWindow(window: *mut c_void, relation: u32) -> *mut c_void;
    fn GetWindowThreadProcessId(window: *mut c_void, process: *mut u32) -> u32;
    fn IsWindowVisible(window: *mut c_void) -> i32;
}

extern "system" fn visit(window: *mut c_void, data: isize) -> i32 {
    const OWNER: u32 = 4;
    let mut process = 0;
    // SAFETY: EnumWindows hands out live windows, and `data` is the list `clear_overlay` passed it.
    unsafe {
        GetWindowThreadProcessId(window, &mut process);
        if process == std::process::id() && IsWindowVisible(window) != 0 && GetWindow(window, OWNER).is_null() {
            (*(data as *mut Vec<*mut c_void>)).push(window);
        }
    }
    1
}

// Phoenix sets the overlay again only when its count changes, so one drawn before the plugin was on stays until then.
fn clear_overlay() {
    let mut windows: Vec<*mut c_void> = Vec::new();
    // SAFETY: plain Win32 and COM calls on this process's own windows. The interface's slots are the documented order,
    // and the one reference is released before the apartment is left.
    unsafe {
        EnumWindows(visit, (&raw mut windows) as isize);
        let apartment = CoInitializeEx(std::ptr::null_mut(), 2);
        let mut list: *mut c_void = std::ptr::null_mut();
        if CoCreateInstance(&TASKBAR_LIST, std::ptr::null_mut(), 1, &IID_TASKBAR_LIST3, &mut list) >= 0
            && !list.is_null()
        {
            let slot = |index: usize| *(*list.cast::<*const usize>()).add(index);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(slot(RELEASE));
            let init: unsafe extern "system" fn(*mut c_void) -> i32 = std::mem::transmute(slot(HR_INIT));
            let set: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *const u16) -> i32 =
                std::mem::transmute(slot(SET_OVERLAY_ICON));
            if init(list) >= 0 {
                for &window in &windows {
                    set(list, window, std::ptr::null_mut(), std::ptr::null());
                }
            }
            release(list);
        }
        if apartment >= 0 {
            CoUninitialize();
        }
    }
}

fn apply() {
    let on = settings_model::get_or(ENABLED, false);
    if ON.swap(on.into(), Ordering::AcqRel) == 0 && on && OVERLAY_TRAMP.load(Ordering::Acquire) != 0 {
        std::thread::spawn(clear_overlay);
    }
}

pub fn install(image: &Image) -> String {
    // SAFETY: each entry forwards every register and stack word of its target but the one argument it is about.
    let overlay = locate_overlay(image).and_then(|at| {
        let hook = unsafe { Hook::install(at, overlay_entry as *const () as usize, &OVERLAY_TRAMP) }?;
        std::mem::forget(hook);
        Ok(at)
    });
    let tray = locate_tray(image).and_then(|picker| {
        PLAIN.store(picker.plain, Ordering::Release);
        UNREAD.store(picker.unread, Ordering::Release);
        // SAFETY: as above.
        let hook = unsafe { Hook::install(picker.at, tray_entry as *const () as usize, &TRAY_TRAMP) }?;
        std::mem::forget(hook);
        Ok(picker.at)
    });
    apply();
    settings_model::on_change(|path| {
        if path == ENABLED {
            apply();
        }
    });
    let describe = |found: Result<usize, String>| match found {
        Ok(at) => format!("hooked at {:#x}", at - image.base),
        Err(err) => format!("off ({err})"),
    };
    format!(
        "NoSystemBadge: taskbar overlay {}, tray picture {}",
        describe(overlay),
        describe(tray)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_unread_picture_changes_while_the_plugin_is_on() {
        extern "C" fn pick(_: usize, state: u8) -> u8 {
            state
        }
        TRAY_TRAMP.store(pick as *const () as usize, Ordering::Release);
        PLAIN.store(0, Ordering::Release);
        UNREAD.store(1, Ordering::Release);
        // SAFETY: the entry jumps to `pick`, which has this signature.
        let entry: extern "C" fn(usize, u8) -> u8 = unsafe { std::mem::transmute(tray_entry as *const ()) };
        ON.store(0, Ordering::Release);
        assert_eq!([entry(0, 0), entry(0, 1), entry(0, 2)], [0, 1, 2]);
        ON.store(1, Ordering::Release);
        assert_eq!([entry(0, 0), entry(0, 1), entry(0, 2)], [0, 0, 2]);
        ON.store(0, Ordering::Release);
    }

    #[test]
    fn locates_the_badges() {
        use crate::utils::pins::{Address, Byte, Pins};
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
            return;
        };
        if image.arm64 {
            return;
        }
        let overlay = locate_overlay(&image).unwrap();
        let tray = locate_tray(&image).unwrap();
        let mut pins = Pins::open(&image, "no_system_badge");
        pins.pin("overlay", Address(overlay - image.base));
        pins.pin("tray", Address(tray.at - image.base));
        pins.pin("tray_plain", Byte(tray.plain));
        pins.pin("tray_unread", Byte(tray.unread));
    }
}
