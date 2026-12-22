// ImageZoom's lens over Phoenix's media viewer. Phoenix draws the viewer itself, so the lens is a small window of ours
// that clicks go through: while the left button is held in the viewer it follows the pointer and shows the screen under
// it enlarged. Phoenix tells no one that its viewer is open, so the function that paints the viewer's picture is hooked,
// and a press only counts when a paint comes with it. The window is adapted from PhoeCord's lens_window.rs
// (GPL-3.0-or-later).

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, Once, PoisonError};

use serde_json::Value;

use super::locate::functions_referencing;
use crate::plugins::natives;
use crate::taskbar_icon::Message;
use crate::utils::hook::Hook;
use crate::utils::image::Image;

// A paint this long before the press still means the viewer is open.
const RECENT_MS: u64 = 500;
const TICK_MS: u32 = 16;
const TIMER: usize = 1;

const WM_TIMER: u32 = 0x113;
const WM_SHOW: u32 = 0x8001;
const WS_POPUP: u32 = 0x8000_0000;
// Layered, clicks go through, on top, not in the task bar, never active.
const LENS_STYLE: u32 = 0x8_0000 | 0x20 | 0x8 | 0x80 | 0x800_0000;
const LWA_ALPHA: u32 = 2;
const EXCLUDE_FROM_CAPTURE: u32 = 0x11;
const TOPMOST: isize = -1;
const NO_ACTIVATE_SHOW: u32 = 0x10 | 0x40;
const COLOR_ON_COLOR: i32 = 3;
const HALFTONE: i32 = 4;
const SRCCOPY: u32 = 0x00cc_0020;

type Handle = *mut c_void;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Lens {
    size: f32,
    zoom: f32,
    square: bool,
    nearest: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Class {
    style: u32,
    procedure: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    name: *const u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetTickCount64() -> u64;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateEllipticRgn(left: i32, top: i32, right: i32, bottom: i32) -> Handle;
    fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> Handle;
    fn SetBrushOrgEx(dc: Handle, x: i32, y: i32, before: *mut Point) -> i32;
    fn SetStretchBltMode(dc: Handle, mode: i32) -> i32;
    fn StretchBlt(
        to: Handle,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        from: Handle,
        from_x: i32,
        from_y: i32,
        from_width: i32,
        from_height: i32,
        operation: u32,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        extended: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        data: *const c_void,
    ) -> Handle;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn GetDC(window: Handle) -> Handle;
    fn GetDpiForWindow(window: Handle) -> u32;
    fn GetForegroundWindow() -> Handle;
    fn GetMessageW(message: *mut Message, window: Handle, first: u32, last: u32) -> i32;
    fn KillTimer(window: Handle, timer: usize) -> i32;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn RegisterClassW(class: *const Class) -> u16;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
    fn SetLayeredWindowAttributes(window: Handle, key: u32, alpha: u8, flags: u32) -> i32;
    fn SetTimer(window: Handle, timer: usize, ms: u32, procedure: *const c_void) -> usize;
    fn SetWindowDisplayAffinity(window: Handle, affinity: u32) -> i32;
    fn SetWindowPos(window: Handle, after: isize, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
    fn SetWindowRgn(window: Handle, region: Handle, redraw: i32) -> i32;
    fn ShowWindow(window: Handle, command: i32) -> i32;
    fn GetAsyncKeyState(key: i32) -> i16;
}

unsafe extern "C" {
    fn eq_viewer_image_entry();
}

// The painter takes floats too, and how many arguments it has does not matter here: every register that carries one is
// kept, and the jump leaves the stack as it was.
core::arch::global_asm!(
    ".globl eq_viewer_image_entry",
    ".p2align 4",
    "eq_viewer_image_entry:",
    "    push rcx",
    "    push rdx",
    "    push r8",
    "    push r9",
    "    sub rsp, 0x68",
    "    movups [rsp + 0x20], xmm0",
    "    movups [rsp + 0x30], xmm1",
    "    movups [rsp + 0x40], xmm2",
    "    movups [rsp + 0x50], xmm3",
    "    call {painted}",
    "    movups xmm0, [rsp + 0x20]",
    "    movups xmm1, [rsp + 0x30]",
    "    movups xmm2, [rsp + 0x40]",
    "    movups xmm3, [rsp + 0x50]",
    "    add rsp, 0x68",
    "    pop r9",
    "    pop r8",
    "    pop rdx",
    "    pop rcx",
    "    jmp qword ptr [rip + {trampoline}]",
    painted = sym painted,
    trampoline = sym TRAMPOLINE,
);

static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static LENS: Mutex<Option<Lens>> = Mutex::new(None);
static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
// Times in GetTickCount64's ms, 0 for never. PRESSED is 0 again once the button is up.
static PAINTED: AtomicU64 = AtomicU64::new(0);
static PRESSED: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    // SAFETY: takes nothing.
    unsafe { GetTickCount64() }.max(1)
}

fn wanted() -> Option<Lens> {
    *LENS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn in_viewer(pressed: u64, painted: u64) -> bool {
    pressed != 0 && painted != 0 && painted + RECENT_MS >= pressed
}

/// Whether the lens is over the viewer now, so the wheel is its own.
pub(super) fn shown() -> bool {
    in_viewer(PRESSED.load(Ordering::Acquire), PAINTED.load(Ordering::Acquire)) && wanted().is_some()
}

extern "C" fn painted() {
    PAINTED.store(now(), Ordering::Release);
    wake();
}

/// The left button went down or up in a Phoenix window.
pub(super) fn button(down: bool) {
    PRESSED.store(if down { now() } else { 0 }, Ordering::Release);
    wake();
}

fn wake() {
    let window = WINDOW.load(Ordering::Acquire);
    if !window.is_null() && shown() {
        // SAFETY: the window lives as long as the process.
        unsafe { PostMessageW(window, WM_SHOW, 0, 0) };
    }
}

// The square a lens of this side covers, and the smaller one it shows, both around the pointer.
fn squares(pointer: Point, side: i32, zoom: f32) -> [(i32, i32, i32); 2] {
    let part = ((side as f32 / zoom.max(1.0)).round() as i32).max(1);
    [side, part].map(|side| (pointer.x - side / 2, pointer.y - side / 2, side))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// SAFETY: for both, `window` is the lens, on its own thread.
unsafe fn draw(window: Handle, lens: Lens) {
    let mut pointer = Point::default();
    if GetCursorPos(&mut pointer) == 0 {
        return;
    }
    let dpi = GetDpiForWindow(GetForegroundWindow()).max(96);
    let side = (lens.size * dpi as f32 / 96.0).round().clamp(1.0, 4000.0) as i32;
    let [(x, y, side), (from_x, from_y, part)] = squares(pointer, side, lens.zoom);
    let region = if lens.square {
        CreateRectRgn(0, 0, side, side)
    } else {
        CreateEllipticRgn(0, 0, side + 1, side + 1)
    };
    // The window owns its region from here on.
    SetWindowRgn(window, region, 0);
    SetWindowPos(window, TOPMOST, x, y, side, side, NO_ACTIVATE_SHOW);
    let screen = GetDC(std::ptr::null_mut());
    let own = GetDC(window);
    if !screen.is_null() && !own.is_null() {
        SetStretchBltMode(own, if lens.nearest { COLOR_ON_COLOR } else { HALFTONE });
        SetBrushOrgEx(own, 0, 0, std::ptr::null_mut());
        StretchBlt(own, 0, 0, side, side, screen, from_x, from_y, part, part, SRCCOPY);
    }
    if !own.is_null() {
        ReleaseDC(window, own);
    }
    if !screen.is_null() {
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

unsafe extern "system" fn procedure(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    if !matches!(message, WM_SHOW | WM_TIMER) {
        return DefWindowProcW(window, message, wparam, lparam);
    }
    // A release outside the window is never told to Phoenix.
    let held = GetAsyncKeyState(1) < 0;
    match wanted().filter(|_| held && shown()) {
        Some(lens) => {
            if message == WM_SHOW {
                SetTimer(window, TIMER, TICK_MS, std::ptr::null());
            }
            draw(window, lens);
        }
        None => {
            KillTimer(window, TIMER);
            ShowWindow(window, 0);
        }
    }
    0
}

fn run() {
    let name = wide("OkcordImageLens");
    // SAFETY: plain window calls on this thread's own window. The name outlives them.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        RegisterClassW(&Class {
            style: 0,
            procedure,
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: std::ptr::null_mut(),
            cursor: std::ptr::null_mut(),
            background: std::ptr::null_mut(),
            menu: std::ptr::null(),
            name: name.as_ptr(),
        });
        let null = std::ptr::null_mut();
        let window = CreateWindowExW(
            LENS_STYLE,
            name.as_ptr(),
            name.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null,
            null,
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            return crate::log("ImageZoom: no lens, its window was refused");
        }
        SetLayeredWindowAttributes(window, 0, 255, LWA_ALPHA);
        // Without this the lens would enlarge itself.
        if SetWindowDisplayAffinity(window, EXCLUDE_FROM_CAPTURE) == 0 {
            return crate::log("ImageZoom: no lens, this Windows cannot leave a window out of what it copies");
        }
        WINDOW.store(window, Ordering::Release);
        let mut message = std::mem::zeroed::<Message>();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
}

fn parse(options: &Value) -> Result<Option<Lens>, String> {
    if options.is_null() {
        return Ok(None);
    }
    let number = |name: &str, least: f32, most: f32| {
        options[name]
            .as_f64()
            .map(|value| (value as f32).clamp(least, most))
            .ok_or_else(|| format!("setImageLens expects a number as {name}"))
    };
    Ok(Some(Lens {
        size: number("size", 50.0, 1000.0)?,
        zoom: number("zoom", 1.0, 50.0)?,
        square: options["square"].as_bool().unwrap_or(false),
        nearest: options["nearest"].as_bool().unwrap_or(false),
    }))
}

fn locate(image: &Image) -> Result<usize, String> {
    let found: Vec<usize> = functions_referencing(image, b"media-viewer-image")
        .into_iter()
        .collect();
    let [painter] = found[..] else {
        return Err(format!("the viewer's painter is not unique ({} matches)", found.len()));
    };
    // GPUI only reaches it through the vtable of the element that paints, so nothing calls it directly.
    if !image.callers(painter).is_empty() || image.pointer_refs(painter).is_empty() {
        return Err("the viewer's painter is not an element's method".to_owned());
    }
    Ok(painter)
}

pub fn install(image: &Image) -> String {
    static STARTED: Once = Once::new();
    let painter = match locate(image) {
        Ok(painter) => painter,
        Err(error) => return format!("ImageZoom: {error}"),
    };
    // SAFETY: the painter's entry. The detour keeps every argument register and the stack.
    match unsafe { Hook::install(painter, eq_viewer_image_entry as *const () as usize, &TRAMPOLINE) } {
        Ok(hook) => std::mem::forget(hook),
        Err(error) => return format!("ImageZoom: hook failed: {error}"),
    }
    natives::register("setImageLens", |args| {
        let lens = parse(&args[0])?;
        *LENS.lock().unwrap_or_else(PoisonError::into_inner) = lens;
        if lens.is_some() {
            STARTED.call_once(|| {
                std::thread::spawn(run);
            });
        }
        Ok(Value::Null)
    });
    natives::register("imageLensShown", |_| Ok(Value::Bool(shown())));
    format!("ImageZoom: watches the viewer's painter at {:#x}", painter - image.base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn locates_the_viewers_painter() {
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
            return;
        };
        let painter = locate(&image).unwrap_or_else(|error| panic!("{error}"));
        crate::utils::pins::Pins::open(&image, "image_zoom").address("painter", painter);
    }

    #[test]
    fn a_press_counts_only_with_a_paint_of_the_viewer() {
        assert!(!in_viewer(0, 1000));
        assert!(!in_viewer(5000, 0));
        assert!(!in_viewer(5000, 4499));
        assert!(in_viewer(5000, 4500));
        assert!(in_viewer(5000, 5016));
    }

    #[test]
    fn the_lens_is_around_the_pointer_and_shows_a_smaller_square() {
        let pointer = Point { x: 500, y: 300 };
        assert_eq!(squares(pointer, 200, 2.0), [(400, 200, 200), (450, 250, 100)]);
        assert_eq!(squares(pointer, 50, 0.1)[1], (475, 275, 50));
    }

    #[test]
    fn options_are_kept_in_their_range() {
        assert_eq!(parse(&Value::Null), Ok(None));
        let lens = parse(&json!({ "size": 5, "zoom": 90, "square": true }))
            .unwrap()
            .unwrap();
        assert_eq!(
            lens,
            Lens {
                size: 50.0,
                zoom: 50.0,
                square: true,
                nearest: false
            }
        );
        assert!(parse(&json!({ "size": 5 })).is_err());
    }
}
