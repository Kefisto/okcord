// PictureInPicture's window: a message's video in a small window over all others, as Vencord's plugin gets from the
// browser. Phoenix draws its videos itself, so the window plays the file again in a WebView2 page of its own, with the
// runtime Phoenix uses for its embeds and a data folder of ours. Adapted from PhoeCord's video_window.rs
// (GPL-3.0-or-later). Interface ids and vtable slots are from WebView2.idl.

use crate::taskbar_icon::Message;
use std::cell::Cell;
use std::ffi::{OsString, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use serde_json::Value;

use super::embed_scripts::{
    CONTROLLER_DONE, E_NOINTERFACE, E_POINTER, ENVIRONMENT_DONE, EXPORT, Guid, Hresult, MODULE, UNKNOWN, method,
    release,
};

const LONGER_SIDE: u32 = 480;
const SHORTEST_SIDE: u32 = 160;
const MARGIN: i32 = 24;
const RUNTIME: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

const ADD_REF: usize = 1;
const ENVIRONMENT_CREATE_CONTROLLER: usize = 3;
const CONTROLLER_PUT_BOUNDS: usize = 6;
const CONTROLLER_CLOSE: usize = 24;
const CONTROLLER_GET_CORE: usize = 25;
const CORE_NAVIGATE_TO_STRING: usize = 6;

const WS_VISIBLE_FRAME: u32 = 0x1000_0000 | 0x00c0_0000 | 0x0008_0000 | 0x0004_0000;
const WS_EX_ON_TOP: u32 = 0x8 | 0x80;
const WM_DESTROY: u32 = 0x2;
const WM_SIZE: u32 = 0x5;
const WM_CLOSE: u32 = 0x10;
const SPI_GETWORKAREA: u32 = 0x30;
const IDC_ARROW: usize = 32512;
const COINIT_APARTMENTTHREADED: u32 = 2;

type Handle = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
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
    fn GetProcAddress(module: Handle, name: *const u8) -> *const c_void;
    fn LoadLibraryW(path: *const u16) -> Handle;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    fn CoUninitialize();
}

#[link(name = "user32")]
unsafe extern "system" {
    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: i32, extended: u32) -> i32;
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
    fn DestroyWindow(window: Handle) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
    fn GetDpiForSystem() -> u32;
    fn GetMessageW(message: *mut Message, window: Handle, first: u32, last: u32) -> i32;
    fn LoadCursorW(instance: Handle, name: usize) -> Handle;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn PostQuitMessage(code: i32);
    fn RegisterClassW(class: *const Class) -> u16;
    fn SystemParametersInfoW(action: u32, wparam: u32, value: *mut Rect, flags: u32) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
}

static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    // The window's web view controller, null until the runtime made it.
    static CONTROLLER: Cell<Handle> = const { Cell::new(std::ptr::null_mut()) };
}

type CreateEnvironment = unsafe extern "system" fn(i32, i32, *const u16, Handle, Handle) -> Hresult;

struct Video {
    url: String,
    size: (u32, u32),
    looping: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// Only Discord's own hosts, which the page's policy allows too, and nothing that could end the attribute.
fn plays(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let proxy = host
        .strip_prefix("images-ext-")
        .and_then(|rest| rest.strip_suffix(".discordapp.net"))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
    (proxy || matches!(host, "cdn.discordapp.com" | "media.discordapp.net"))
        && !url
            .chars()
            .any(|c| c.is_control() || matches!(c, ' ' | '"' | '\'' | '<' | '>' | '\\' | '`'))
}

fn window_size((width, height): (u32, u32)) -> (i32, i32) {
    let (width, height) = if width == 0 || height == 0 {
        (16, 9)
    } else {
        (width, height)
    };
    let longer = f64::from(width.max(height));
    let scale = |side: u32| {
        let side = (f64::from(side) * f64::from(LONGER_SIDE) / longer).round() as u32;
        side.clamp(SHORTEST_SIDE, LONGER_SIDE) as i32
    };
    (scale(width), scale(height))
}

fn page(video: &Video) -> String {
    let looping = if video.looping { " loop" } else { "" };
    let url = video.url.replace('&', "&amp;");
    [
        "<!DOCTYPE html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; ",
        "media-src https://cdn.discordapp.com https://*.discordapp.net; style-src 'unsafe-inline'; script-src 'unsafe-inline'\">",
        "<style>html,body{margin:0;height:100%;background:#000;overflow:hidden}",
        "video{display:block;width:100%;height:100%;object-fit:contain}</style>",
        &format!("<video id=\"v\" src=\"{url}\" controls autoplay playsinline{looping}></video>"),
        "<script>v.play().catch(()=>{v.muted=true;v.play().catch(()=>{})})</script>",
    ]
    .concat()
}

fn newest(folders: impl Iterator<Item = String>) -> Option<String> {
    folders
        .filter_map(|name| {
            let version: Option<Vec<u32>> = name.split('.').map(|part| part.parse().ok()).collect();
            Some((version.filter(|version| version.len() > 1)?, name))
        })
        .max()
        .map(|(_, name)| name)
}

// Phoenix loads the runtime with its first embed. Before that it is found the way Microsoft documents, by its folder.
fn runtime() -> Option<PathBuf> {
    let machine = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    let user = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let profile = std::env::var_os("USERPROFILE").map(|folder| PathBuf::from(folder).join("AppData").join("Local"));
    [machine, user, profile].into_iter().flatten().find_map(|root| {
        let folder = root.join("Microsoft").join("EdgeWebView").join("Application");
        let names = std::fs::read_dir(&folder).ok()?.flatten();
        let version = newest(names.filter_map(|entry| OsString::into_string(entry.file_name()).ok()))?;
        let dll = library(&folder.join(version));
        dll.is_file().then_some(dll)
    })
}

fn library(version: &Path) -> PathBuf {
    version.join("EBWebView").join("x64").join(MODULE)
}

fn create_environment() -> Result<CreateEnvironment, String> {
    let module = wide(MODULE);
    // SAFETY: plain lookups with names that end in a zero. The export has the type WebView2's own loader calls it with.
    unsafe {
        let mut handle = GetModuleHandleW(module.as_ptr());
        if handle.is_null() {
            let path = runtime().ok_or_else(|| format!("the WebView2 runtime {RUNTIME} is not installed"))?;
            handle = LoadLibraryW(wide(&path.to_string_lossy()).as_ptr());
        }
        let name: Vec<u8> = EXPORT.iter().copied().chain([0]).collect();
        let create = if handle.is_null() {
            std::ptr::null()
        } else {
            GetProcAddress(handle, name.as_ptr())
        };
        if create.is_null() {
            return Err("the WebView2 runtime did not load".to_owned());
        }
        Ok(std::mem::transmute::<*const c_void, CreateEnvironment>(create))
    }
}

// A completed handler of our own that runs `done` once.
#[repr(C)]
struct Handler {
    vtable: *const HandlerVtable,
    owners: AtomicU32,
    interface: Guid,
    done: Cell<Option<Done>>,
}

type Done = Box<dyn FnOnce(Hresult, Handle)>;

#[repr(C)]
struct HandlerVtable {
    query: unsafe extern "system" fn(*mut Handler, *const Guid, *mut Handle) -> Hresult,
    add_owner: unsafe extern "system" fn(*mut Handler) -> u32,
    release: unsafe extern "system" fn(*mut Handler) -> u32,
    invoke: unsafe extern "system" fn(*mut Handler, Hresult, Handle) -> Hresult,
}

static HANDLER: HandlerVtable = HandlerVtable {
    query: handler_query,
    add_owner: handler_add_owner,
    release: handler_release,
    invoke: handler_invoke,
};

fn handler(interface: Guid, done: impl FnOnce(Hresult, Handle) + 'static) -> Handle {
    Box::into_raw(Box::new(Handler {
        vtable: &HANDLER,
        owners: AtomicU32::new(1),
        interface,
        done: Cell::new(Some(Box::new(done))),
    }))
    .cast()
}

// SAFETY: for the four, `this` is a handler of ours that COM still owns, on the thread that made it.
unsafe extern "system" fn handler_query(this: *mut Handler, id: *const Guid, out: *mut Handle) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    if !id.is_null() && (*id == UNKNOWN || *id == (*this).interface) {
        handler_add_owner(this);
        out.write(this.cast());
        return 0;
    }
    out.write(std::ptr::null_mut());
    E_NOINTERFACE
}

unsafe extern "system" fn handler_add_owner(this: *mut Handler) -> u32 {
    (*this).owners.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn handler_release(this: *mut Handler) -> u32 {
    let left = (*this).owners.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(this));
    }
    left
}

unsafe extern "system" fn handler_invoke(this: *mut Handler, status: Hresult, result: Handle) -> Hresult {
    if let Some(done) = (*this).done.take()
        && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| done(status, result))).is_err()
    {
        crate::log("PictureInPicture: a web view callback panicked");
    }
    0
}

fn fit(window: Handle) {
    let controller = CONTROLLER.get();
    if controller.is_null() {
        return;
    }
    let mut rect = Rect::default();
    // SAFETY: this thread's window, and a controller it holds.
    unsafe {
        if GetClientRect(window, &mut rect) != 0 {
            let put: extern "system" fn(Handle, Rect) -> Hresult =
                std::mem::transmute(method(controller, CONTROLLER_PUT_BOUNDS));
            put(controller, rect);
        }
    }
}

unsafe extern "system" fn procedure(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    match message {
        WM_SIZE => fit(window),
        WM_DESTROY => {
            let controller = CONTROLLER.replace(std::ptr::null_mut());
            if !controller.is_null() {
                let close: extern "system" fn(Handle) -> Hresult =
                    std::mem::transmute(method(controller, CONTROLLER_CLOSE));
                close(controller);
                release(controller);
            }
            let _ = WINDOW.compare_exchange(window, std::ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire);
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(window, message, wparam, lparam)
}

fn give_up(window: Handle, why: &str, status: Hresult) {
    crate::log(&format!("PictureInPicture: {why} ({status:#x})"));
    // SAFETY: this thread's window.
    unsafe { DestroyWindow(window) };
}

fn environment_made(window: Handle, page: Vec<u16>, status: Hresult, environment: Handle) {
    if status < 0 || environment.is_null() {
        return give_up(window, "no web view environment", status);
    }
    let done = handler(CONTROLLER_DONE, move |status, controller| {
        controller_made(window, &page, status, controller);
    });
    // SAFETY: a live environment, which takes its own reference to the handler.
    let status = unsafe {
        let create: extern "system" fn(Handle, Handle, Handle) -> Hresult =
            std::mem::transmute(method(environment, ENVIRONMENT_CREATE_CONTROLLER));
        let status = create(environment, window, done);
        handler_release(done.cast());
        status
    };
    if status < 0 {
        give_up(window, "no web view", status);
    }
}

fn controller_made(window: Handle, page: &[u16], status: Hresult, controller: Handle) {
    if status < 0 || controller.is_null() {
        return give_up(window, "no web view", status);
    }
    // SAFETY: the runtime hands over a live controller. The window keeps a reference until it closes, the view is
    // released once it has its page.
    unsafe {
        let add_ref: extern "system" fn(Handle) -> u32 = std::mem::transmute(method(controller, ADD_REF));
        add_ref(controller);
        CONTROLLER.set(controller);
        fit(window);
        let get: extern "system" fn(Handle, *mut Handle) -> Hresult =
            std::mem::transmute(method(controller, CONTROLLER_GET_CORE));
        let mut view = std::ptr::null_mut();
        let status = get(controller, &mut view);
        if status < 0 || view.is_null() {
            return give_up(window, "the web view has no page", status);
        }
        let navigate: extern "system" fn(Handle, *const u16) -> Hresult =
            std::mem::transmute(method(view, CORE_NAVIGATE_TO_STRING));
        let status = navigate(view, page.as_ptr());
        release(view);
        if status < 0 {
            give_up(window, "the page was refused", status);
        }
    }
}

fn run(create: CreateEnvironment, video: &Video) -> Result<(), String> {
    let name = wide("EquicordPictureInPicture");
    // SAFETY: plain window calls on this thread's own window. The names outlive the calls, and the class name is copied.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        // Fails when an earlier window registered it already.
        RegisterClassW(&Class {
            style: 0,
            procedure,
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: std::ptr::null_mut(),
            cursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            background: std::ptr::null_mut(),
            menu: std::ptr::null(),
            name: name.as_ptr(),
        });
        let dpi = GetDpiForSystem().max(96) as i32;
        let (width, height) = window_size(video.size);
        let mut frame = Rect {
            right: width * dpi / 96,
            bottom: height * dpi / 96,
            ..Rect::default()
        };
        AdjustWindowRectEx(&mut frame, WS_VISIBLE_FRAME, 0, WS_EX_ON_TOP);
        let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
        let mut area = Rect::default();
        let (x, y) = if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area, 0) != 0 {
            let margin = MARGIN * dpi / 96;
            (area.right - width - margin, area.bottom - height - margin)
        } else {
            (0, 0)
        };
        let window = CreateWindowExW(
            WS_EX_ON_TOP,
            name.as_ptr(),
            wide("Picture in Picture").as_ptr(),
            WS_VISIBLE_FRAME,
            x,
            y,
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            return Err("the window was refused".to_owned());
        }
        let before = WINDOW.swap(window, Ordering::AcqRel);
        if !before.is_null() {
            PostMessageW(before, WM_CLOSE, 0, 0);
        }
        let folder = wide(&crate::home().join("cache").join("webview").to_string_lossy());
        let page = wide(&page(video));
        let done = handler(ENVIRONMENT_DONE, move |status, environment| {
            environment_made(window, page, status, environment);
        });
        // The arguments WebView2's own loader passes: look for a running instance, an installed runtime, no options.
        let status = create(1, 0, folder.as_ptr(), std::ptr::null_mut(), done);
        handler_release(done.cast());
        if status < 0 {
            give_up(window, "no web view environment", status);
        }
        let mut message = std::mem::zeroed::<Message>();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

/// `openVideoWindow({ url, width, height, loop })`.
fn open(args: &Value) -> Result<Value, String> {
    let options = &args[0];
    let url = options["url"].as_str().unwrap_or_default();
    if !plays(url) {
        return Err("openVideoWindow plays videos from Discord's hosts only".to_owned());
    }
    let side = |name: &str| options[name].as_f64().map_or(0, |side| side.clamp(0.0, 1e5) as u32);
    let video = Video {
        url: url.to_owned(),
        size: (side("width"), side("height")),
        looping: options["loop"].as_bool().unwrap_or(false),
    };
    let create = create_environment()?;
    std::thread::Builder::new()
        .name("equicord-video".to_owned())
        .spawn(move || {
            // SAFETY: a new thread becomes the single threaded apartment WebView2 needs.
            unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
            if let Err(error) = run(create, &video) {
                crate::log(&format!("PictureInPicture: {error}"));
            }
            // SAFETY: pairs with the call above.
            unsafe { CoUninitialize() };
        })
        .map_err(|error| error.to_string())?;
    Ok(Value::Bool(true))
}

pub fn install() -> String {
    crate::plugins::natives::register("openVideoWindow", open);
    "PictureInPicture: ready".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_on_discords_hosts_are_played() {
        assert!(plays("https://cdn.discordapp.com/attachments/1/2/a.mp4?ex=1&is=2"));
        assert!(plays("https://images-ext-1.discordapp.net/external/a/b.mp4"));
        for url in [
            "http://cdn.discordapp.com/a.mp4",
            "https://cdn.discordapp.com.example.com/a.mp4",
            "https://images-ext-.discordapp.net/a.mp4",
            "https://cdn.discordapp.com/a.mp4\" onerror=\"x",
        ] {
            assert!(!plays(url), "{url}");
        }
    }

    #[test]
    fn the_window_keeps_the_shape_of_the_video() {
        assert_eq!(window_size((1920, 1080)), (480, 270));
        assert_eq!(window_size((1080, 1920)), (270, 480));
        assert_eq!(window_size((0, 0)), (480, 270));
        assert_eq!(window_size((4000, 100)), (480, 160));
    }

    #[test]
    fn the_newest_runtime_is_taken() {
        let names = ["120.0.2210.91", "99.0.1", "SetupMetrics", "120.0.2210.133"].map(str::to_owned);
        assert_eq!(newest(names.into_iter()).as_deref(), Some("120.0.2210.133"));
        assert_eq!(newest(std::iter::empty()), None);
    }

    #[test]
    fn the_page_loops_when_asked() {
        let mut video = Video {
            url: "https://cdn.discordapp.com/a.mp4?a=1&b=2".to_owned(),
            size: (0, 0),
            looping: true,
        };
        assert!(page(&video).contains("a=1&amp;b=2\" controls autoplay playsinline loop>"));
        video.looping = false;
        assert!(page(&video).contains("playsinline>"));
    }
}
