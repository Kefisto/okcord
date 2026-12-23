use std::collections::{BTreeSet, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iced_x86::Mnemonic;

use super::locate::{read_u32, x86_code, x86_entry, x86_has_immediate};
use crate::api::settings_model;
use crate::components::gpui::{self, Div, Gpui};
use crate::utils::arm64::{self, Ins};
use crate::utils::hook::{Hook, replace_direct_call};
use crate::utils::image::{Branch, Callees, Image};

static UPLOAD_BTN_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CHILD: AtomicUsize = AtomicUsize::new(0);
static RIGHT_CLICKS: AtomicBool = AtomicBool::new(false);

pub fn locate_better_upload_button(image: &Image) -> Result<usize, String> {
    let closers = image.functions_in_file(b"chat/actions/pickers.rs");
    if closers.is_empty() {
        return Err("pickers.rs closer not found".to_owned());
    }
    let mut sites: Vec<usize> = closers.iter().flat_map(|&(start, _)| image.call_refs(start)).collect();
    sites.extend(
        closers
            .iter()
            .flat_map(|&(start, _)| image.through_slots(start, Branch::CallOrJump)),
    );
    let mut matches: Vec<usize> = sites
        .into_iter()
        .filter_map(|site| image.function_bounds(site))
        .filter(|&(start, end)| {
            if end - start > 0x100 {
                return false;
            }
            let mut compares: HashMap<u32, usize> = HashMap::new();
            if image.arm64 {
                for pc in (start..end).step_by(4) {
                    if let Some(Ins::Add {
                        rd: 31,
                        rn,
                        imm: -2,
                        flags: true,
                    }) = read_u32(image, pc).map(|word| arm64::decode(word, pc))
                    {
                        *compares.entry(rn as u32).or_default() += 1;
                    }
                }
            } else {
                for ins in x86_code(image, start, end) {
                    if ins.mnemonic() == Mnemonic::Cmp && ins.op0_register().is_gpr64() && x86_has_immediate(&ins, 2) {
                        *compares.entry(ins.op0_register().full_register() as u32).or_default() += 1;
                    }
                }
            }
            compares.values().any(|&count| count >= 2)
        })
        .map(|(start, _)| start)
        .collect();
    matches.sort_unstable();
    matches.dedup();
    match matches[..] {
        [target] if image.read(image.base, 4) == Some(&b"\x7fELF"[..]) => Ok(target),
        [target] => x86_entry(image, target, 4),
        _ => Err(format!(
            "ChatPane::on_attach_click not unique ({} matches)",
            matches.len()
        )),
    }
}

/// The functions that hand out a closure which ends in a call of `target`.
fn listeners(image: &Image, target: usize) -> BTreeSet<usize> {
    const LEAF: usize = 0x20;
    const CALL_SLOTS: std::ops::RangeInclusive<usize> = 3..=5;
    let bodies = image.callers(target).into_iter().filter_map(|site| {
        // A leaf has no unwind entry, its vtable is what tells where it starts.
        image.function_start(site).or_else(|| {
            (site - LEAF..=site)
                .rev()
                .find(|&at| !image.pointer_refs(at).is_empty())
        })
    });
    bodies
        .flat_map(|body| image.pointer_refs(body))
        .flat_map(|slot| CALL_SLOTS.map(move |call| slot - 8 * call))
        .flat_map(|vtable| image.lea_refs(vtable))
        .filter_map(|site| image.function_start(site))
        .collect()
}

/// Where the composer puts the finished button into its row, a call of `Div::child`.
fn locate_button_child(image: &Image, clicked: usize) -> Result<(usize, usize), String> {
    const REACH: usize = 0x400;
    let child = gpui::locate::basics(image)?.div_child;
    let composers = image.functions_in_file(b"chat/composer.rs");
    let presses = listeners(image, clicked)
        .into_iter()
        .flat_map(|pressed| listeners(image, pressed))
        .flat_map(|registers| image.callers(registers))
        .filter(|&site| composers.iter().any(|&(start, end)| (start..end).contains(&site)))
        .collect::<BTreeSet<usize>>();
    let [press] = presses.into_iter().collect::<Vec<_>>()[..] else {
        return Err("the button's press listener is not clear".to_owned());
    };
    image
        .branches(press, press + REACH, Callees::CALLS)
        .into_iter()
        .find(|&(_, target)| target == child)
        .ok_or_else(|| "the button is not put into a row".to_owned())
}

type Child = unsafe extern "C-unwind" fn(*mut Div, *mut Div, *mut Div) -> *mut Div;

#[cfg(target_arch = "x86_64")]
unsafe extern "C-unwind" fn put_button(out: *mut Div, row: *mut Div, button: *mut Div) -> *mut Div {
    if settings_model::get_or("plugins.BetterUploadButton.enabled", false) && gpui::is_ready() {
        let channel = crate::plugin_api::chat_buttons::composer_channel();
        // SAFETY: Phoenix hands the finished button over by pointer, which stays its owner's until the call below.
        unsafe { button.write(Gpui.attach_right_click_owned(button.read(), &channel.to_string(), on_right_click)) };
    }
    // SAFETY: set before the call was replaced.
    let original: Child = unsafe { std::mem::transmute(CHILD.load(Ordering::Acquire)) };
    unsafe { original(out, row, button) }
}

fn on_right_click(channel: &str, _app: *mut c_void) {
    if let Err(error) = crate::chat::pane::open_attach_menu(channel) {
        crate::log(&format!("BetterUploadButton: {error}"));
    }
}

/// Opens the menu of the button, as a click does without the plugin.
///
/// # Safety
///
/// `pane` is a ChatPaneView leased to the caller, on the main thread, with its window and Context.
pub(crate) unsafe fn open_menu(pane: *mut c_void, window: *mut c_void, cx: *mut c_void) {
    let original = UPLOAD_BTN_TRAMP.load(Ordering::Acquire);
    if original == 0 {
        return;
    }
    // SAFETY: the trampoline of on_attach_click, which takes the pane, a click count, the window and the Context.
    let click: extern "C-unwind" fn(*mut c_void, usize, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(original) };
    click(pane, 1, window, cx);
}

#[cfg(target_arch = "x86_64")]
fn hear_right_clicks(image: &Image, clicked: usize) -> Result<(), String> {
    let (site, child) = locate_button_child(image, clicked)?;
    replace_direct_call(image, site, child, put_button as *const () as usize, || {
        CHILD.store(child, Ordering::Release);
        Ok(())
    })?;
    RIGHT_CLICKS.store(true, Ordering::Relaxed);
    Ok(())
}

#[cfg(not(target_arch = "x86_64"))]
fn hear_right_clicks(_image: &Image, _clicked: usize) -> Result<(), String> {
    Err("not hooked on this architecture".to_owned())
}

// The menu opens through a command to the pane, which can be missing where the button was found.
fn hears_right_clicks() -> bool {
    RIGHT_CLICKS.load(Ordering::Relaxed) && crate::chat::pane::takes_commands()
}

// Where the button does not hear the right button, Shift stands in for it.
fn shift_held() -> bool {
    let mut click = serde_json::Value::Null;
    crate::plugin_api::extensions::add_click_modifiers(&mut click);
    click["shiftKey"] == true
}

extern "C" fn upload_button_click_count(click_count: usize) -> usize {
    if settings_model::get_or("plugins.BetterUploadButton.enabled", false) {
        match click_count {
            1 if hears_right_clicks() || !shift_held() => 2,
            2 => 1,
            other => other,
        }
    } else {
        click_count
    }
}

#[cfg_attr(all(target_arch = "x86_64", not(windows)), allow(dead_code))]
extern "C-unwind" fn upload_button_detour(pane: *mut c_void, click_count: usize, window: *mut c_void, cx: *mut c_void) {
    let effective = upload_button_click_count(click_count);
    let orig = UPLOAD_BTN_TRAMP.load(Ordering::Acquire);
    let f: extern "C-unwind" fn(*mut c_void, usize, *mut c_void, *mut c_void) = unsafe { std::mem::transmute(orig) };
    f(pane, effective, window, cx);
}

#[cfg(all(target_arch = "x86_64", not(windows)))]
unsafe extern "C" {
    fn eq_upload_button_entry();
}

// on_attach_click tail-jumps into an action handler arguments::forwards cannot bound, so this keeps every argument
// register and the stack and only rewrites click_count in rsi.
#[cfg(all(target_arch = "x86_64", not(windows)))]
core::arch::global_asm!(
    ".globl eq_upload_button_entry",
    ".p2align 4",
    "eq_upload_button_entry:",
    "    push rdi",
    "    push rsi",
    "    push rdx",
    "    push rcx",
    "    push r8",
    "    push r9",
    "    sub rsp, 0x88",
    "    movdqu [rsp], xmm0",
    "    movdqu [rsp + 0x10], xmm1",
    "    movdqu [rsp + 0x20], xmm2",
    "    movdqu [rsp + 0x30], xmm3",
    "    movdqu [rsp + 0x40], xmm4",
    "    movdqu [rsp + 0x50], xmm5",
    "    movdqu [rsp + 0x60], xmm6",
    "    movdqu [rsp + 0x70], xmm7",
    "    mov rdi, rsi",
    "    call {pre}",
    "    mov [rsp + 0xa8], rax",
    "    movdqu xmm0, [rsp]",
    "    movdqu xmm1, [rsp + 0x10]",
    "    movdqu xmm2, [rsp + 0x20]",
    "    movdqu xmm3, [rsp + 0x30]",
    "    movdqu xmm4, [rsp + 0x40]",
    "    movdqu xmm5, [rsp + 0x50]",
    "    movdqu xmm6, [rsp + 0x60]",
    "    movdqu xmm7, [rsp + 0x70]",
    "    add rsp, 0x88",
    "    pop r9",
    "    pop r8",
    "    pop rcx",
    "    pop rdx",
    "    pop rsi",
    "    pop rdi",
    "    jmp qword ptr [rip + {tramp}]",
    pre = sym upload_button_click_count,
    tramp = sym UPLOAD_BTN_TRAMP,
);

pub fn install(image: &Image) -> String {
    #[cfg(not(all(target_arch = "x86_64", not(windows))))]
    let detour = upload_button_detour as *const () as usize;
    #[cfg(all(target_arch = "x86_64", not(windows)))]
    let detour = eq_upload_button_entry as *const () as usize;
    let located = locate_better_upload_button(image);
    let right_clicks = match located {
        Ok(target) => hear_right_clicks(image, target),
        Err(_) => Ok(()),
    };
    match located {
        // SAFETY: `target` starts on_attach_click. The detour forwards all four arguments, the SysV entry keeps every
        // argument register and the stack and only swaps click_count.
        Ok(target) => match unsafe { Hook::install(target, detour, &UPLOAD_BTN_TRAMP) } {
            Ok(h) => {
                std::mem::forget(h);
                let menu = match right_clicks {
                    Ok(()) => "menu on right click".to_owned(),
                    Err(error) => format!("menu on Shift and click ({error})"),
                };
                format!(
                    "BetterUploadButton: hooked on_attach_click at {:#x}, {menu}",
                    target - image.base
                )
            }
            Err(e) => format!("BetterUploadButton: hook failed: {e}"),
        },
        Err(e) => format!("BetterUploadButton: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_on_attach_click() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "better_upload_button");
            let clicked = locate_better_upload_button(&image);
            pins.pin("on_attach_click", clicked.clone().ok().map(at));
            let child = clicked.and_then(|clicked| locate_button_child(&image, clicked));
            assert!(variable != "EQUICORD_TEST_PE" || child.is_ok(), "{child:?}");
            pins.pin("button_child", child.ok().map(|(site, _)| at(site)));
        }
    }
}
