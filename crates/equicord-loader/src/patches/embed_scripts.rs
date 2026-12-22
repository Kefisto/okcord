// Phoenix shows web embeds (YouTube, Spotify) in WebView2, whose runtime DLL it loads when the first one opens. Plugins
// can add a script to every document of those views, before the page's own scripts run (BetterYouTubeEmbeds,
// FixSpotifyEmbeds). The hook waits for the DLL, wraps the handler that gets the environment, then the one that gets
// each view's controller, and adds the scripts before Phoenix sees the view. Interface ids and vtable slots are from
// WebView2.idl. Adapted from PhoeCord's hooks/frame_scripts.rs (GPL-3.0-or-later).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::natives;
use crate::utils::hook::Hook;

pub(super) type Hresult = i32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Guid(u32, u16, u16, [u8; 8]);

pub(super) const fn guid(id: u128) -> Guid {
    Guid(
        (id >> 96) as u32,
        (id >> 80) as u16,
        (id >> 64) as u16,
        (id as u64).to_be_bytes(),
    )
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
    fn VirtualProtect(addr: *const c_void, size: usize, new: u32, old: *mut u32) -> i32;
}

const PAGE_READWRITE: u32 = 4;
pub(super) const E_POINTER: Hresult = 0x8000_4003_u32 as Hresult;
pub(super) const E_NOINTERFACE: Hresult = 0x8000_4002_u32 as Hresult;
pub(super) const MODULE: &str = "EmbeddedBrowserWebView.dll";
pub(super) const EXPORT: &[u8] = b"CreateWebViewEnvironmentWithOptionsInternal";

pub(super) const UNKNOWN: Guid = guid(0x00000000_0000_0000_c000_000000000046);
const ENVIRONMENT: Guid = guid(0xb96d755e_0319_4e92_a296_23436f46a1fc);
const ENVIRONMENT_3: Guid = guid(0x80a22ae3_be7c_4ce2_afe1_5a50056cdeeb);
const ENVIRONMENT_10: Guid = guid(0xee0eb9df_6f12_46ce_b53f_3f47b9c928e0);
const CONTROLLER: Guid = guid(0x4d00c0d1_9434_4eb6_8078_8697a560334f);
pub(super) const ENVIRONMENT_DONE: Guid = guid(0x4e8a3389_c9d8_4bd2_b6b5_124fee6cc14d);
pub(super) const CONTROLLER_DONE: Guid = guid(0x6c4819f3_c9b7_4260_8127_c9f5bde7f68c);
const COMPOSITION_DONE: Guid = guid(0x02fab84b_1428_4fb7_ad45_1b2e64736184);

const QUERY_INTERFACE: usize = 0;
const RELEASE: usize = 2;
const INVOKE: usize = 3;
const CONTROLLER_GET_CORE: usize = 25;
const CORE_ADD_SCRIPT: usize = 27;

const MOST_SCRIPTS: usize = 32;
const LONGEST_SCRIPT: usize = 256 * 1024;

static SCRIPTS: Mutex<BTreeMap<String, Vec<u16>>> = Mutex::new(BTreeMap::new());
static WAITING: AtomicBool = AtomicBool::new(false);
static HOOKED: AtomicBool = AtomicBool::new(false);
static CREATE_ENVIRONMENT: AtomicUsize = AtomicUsize::new(0);

// The environment's methods that make a controller: interface, slot, our function.
struct Maker {
    interface: Guid,
    slot: usize,
    ours: usize,
    original: AtomicUsize,
}

static MAKERS: [Maker; 4] = [
    Maker {
        interface: ENVIRONMENT,
        slot: 3,
        ours: 0,
        original: AtomicUsize::new(0),
    },
    Maker {
        interface: ENVIRONMENT_3,
        slot: 9,
        ours: 1,
        original: AtomicUsize::new(0),
    },
    Maker {
        interface: ENVIRONMENT_10,
        slot: 21,
        ours: 2,
        original: AtomicUsize::new(0),
    },
    Maker {
        interface: ENVIRONMENT_10,
        slot: 22,
        ours: 3,
        original: AtomicUsize::new(0),
    },
];

fn maker(n: usize) -> usize {
    match n {
        0 => make_controller as *const () as usize,
        1 => make_composition as *const () as usize,
        2 => make_controller_with_options as *const () as usize,
        _ => make_composition_with_options as *const () as usize,
    }
}

// SAFETY: for the callers of `method`, `query` and `release`, `object` is a live COM object whose vtable has the slot.
pub(super) unsafe fn method(object: *mut c_void, slot: usize) -> usize {
    (*object.cast::<*const usize>()).add(slot).read()
}

unsafe fn query(object: *mut c_void, interface: &Guid) -> Option<*mut c_void> {
    let ask: extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult =
        std::mem::transmute(method(object, QUERY_INTERFACE));
    let mut out = std::ptr::null_mut();
    (ask(object, interface, &mut out) >= 0 && !out.is_null()).then_some(out)
}

pub(super) unsafe fn release(object: *mut c_void) {
    let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(method(object, RELEASE));
    release(object);
}

// Stands in for a completed handler of Phoenix's: it looks at the result, then hands it on.
#[repr(C)]
struct Handler {
    vtable: *const HandlerVtable,
    owners: AtomicU32,
    inner: *mut c_void,
    interface: Guid,
    seen: unsafe fn(*mut c_void),
}

#[repr(C)]
struct HandlerVtable {
    query: unsafe extern "system" fn(*mut Handler, *const Guid, *mut *mut c_void) -> Hresult,
    add_owner: unsafe extern "system" fn(*mut Handler) -> u32,
    release: unsafe extern "system" fn(*mut Handler) -> u32,
    invoke: unsafe extern "system" fn(*mut Handler, Hresult, *mut c_void) -> Hresult,
}

static HANDLER: HandlerVtable = HandlerVtable {
    query: handler_query,
    add_owner: handler_add_owner,
    release: handler_release,
    invoke: handler_invoke,
};

unsafe extern "system" fn handler_query(this: *mut Handler, id: *const Guid, out: *mut *mut c_void) -> Hresult {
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
        let handler = Box::from_raw(this);
        release(handler.inner);
    }
    left
}

unsafe extern "system" fn handler_invoke(this: *mut Handler, status: Hresult, result: *mut c_void) -> Hresult {
    let handler = &*this;
    if status >= 0 && !result.is_null() {
        let seen = std::panic::AssertUnwindSafe(|| (handler.seen)(result));
        if std::panic::catch_unwind(seen).is_err() {
            crate::log("embed scripts: a view was skipped after a panic");
        }
    }
    let invoke: extern "system" fn(*mut c_void, Hresult, *mut c_void) -> Hresult =
        std::mem::transmute(method(handler.inner, INVOKE));
    invoke(handler.inner, status, result)
}

unsafe fn watched(
    handler: *mut c_void,
    interface: Guid,
    seen: unsafe fn(*mut c_void),
    call: impl FnOnce(*mut c_void) -> Hresult,
) -> Hresult {
    let inner = if handler.is_null() {
        None
    } else {
        query(handler, &interface)
    };
    let Some(inner) = inner else {
        return call(handler);
    };
    let ours = Box::into_raw(Box::new(Handler {
        vtable: &HANDLER,
        owners: AtomicU32::new(1),
        inner,
        interface,
        seen,
    }));
    let status = call(ours.cast());
    handler_release(ours);
    status
}

unsafe extern "system" fn create_environment(a: usize, b: usize, c: usize, d: usize, handler: *mut c_void) -> Hresult {
    let original: extern "system" fn(usize, usize, usize, usize, *mut c_void) -> Hresult =
        std::mem::transmute(CREATE_ENVIRONMENT.load(Ordering::Acquire));
    watched(handler, ENVIRONMENT_DONE, environment_made, |handler| {
        original(a, b, c, d, handler)
    })
}

unsafe fn environment_made(environment: *mut c_void) {
    for (n, maker_of) in MAKERS.iter().enumerate() {
        debug_assert_eq!(maker_of.ours, n);
        let Some(object) = query(environment, &maker_of.interface) else {
            continue;
        };
        let entry = (*object.cast::<*mut usize>()).add(maker_of.slot);
        if let Err(error) = point(entry, maker(n), &maker_of.original) {
            crate::log(&format!("embed scripts: slot {} left alone, {error}", maker_of.slot));
        }
        release(object);
    }
}

unsafe fn point(entry: *mut usize, ours: usize, original: &AtomicUsize) -> Result<(), &'static str> {
    let now = entry.read_volatile();
    if now == ours {
        return Ok(());
    }
    if let Err(kept) = original.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire)
        && kept != now
    {
        return Err("a second vtable has another function there");
    }
    let mut old = 0;
    if VirtualProtect(entry.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old) == 0 {
        return Err("its page could not be made writable");
    }
    AtomicUsize::from_ptr(entry).store(ours, Ordering::Release);
    VirtualProtect(entry.cast(), size_of::<usize>(), old, &mut old);
    Ok(())
}

type Make = extern "system" fn(*mut c_void, usize, *mut c_void) -> Hresult;
type MakeWithOptions = extern "system" fn(*mut c_void, usize, *mut c_void, *mut c_void) -> Hresult;

unsafe extern "system" fn make_controller(this: *mut c_void, window: usize, handler: *mut c_void) -> Hresult {
    let original: Make = std::mem::transmute(MAKERS[0].original.load(Ordering::Acquire));
    watched(handler, CONTROLLER_DONE, controller_made, |handler| {
        original(this, window, handler)
    })
}

unsafe extern "system" fn make_composition(this: *mut c_void, window: usize, handler: *mut c_void) -> Hresult {
    let original: Make = std::mem::transmute(MAKERS[1].original.load(Ordering::Acquire));
    watched(handler, COMPOSITION_DONE, composition_made, |handler| {
        original(this, window, handler)
    })
}

unsafe extern "system" fn make_controller_with_options(
    this: *mut c_void,
    window: usize,
    options: *mut c_void,
    handler: *mut c_void,
) -> Hresult {
    let original: MakeWithOptions = std::mem::transmute(MAKERS[2].original.load(Ordering::Acquire));
    watched(handler, CONTROLLER_DONE, controller_made, |handler| {
        original(this, window, options, handler)
    })
}

unsafe extern "system" fn make_composition_with_options(
    this: *mut c_void,
    window: usize,
    options: *mut c_void,
    handler: *mut c_void,
) -> Hresult {
    let original: MakeWithOptions = std::mem::transmute(MAKERS[3].original.load(Ordering::Acquire));
    watched(handler, COMPOSITION_DONE, composition_made, |handler| {
        original(this, window, options, handler)
    })
}

unsafe fn composition_made(composition: *mut c_void) {
    if let Some(controller) = query(composition, &CONTROLLER) {
        controller_made(controller);
        release(controller);
    }
}

unsafe fn controller_made(controller: *mut c_void) {
    let get: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult =
        std::mem::transmute(method(controller, CONTROLLER_GET_CORE));
    let mut view = std::ptr::null_mut();
    if get(controller, &mut view) < 0 || view.is_null() {
        return;
    }
    let add: extern "system" fn(*mut c_void, *const u16, *mut c_void) -> Hresult =
        std::mem::transmute(method(view, CORE_ADD_SCRIPT));
    for (id, script) in SCRIPTS.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        let status = add(view, script.as_ptr(), std::ptr::null_mut());
        if status < 0 {
            crate::log(&format!("embed scripts: {id} was refused ({status:#x})"));
        }
    }
    release(view);
}

// The address of an export, read from the mapped headers. GetProcAddress is not safe while the DLL is still loading.
unsafe fn export(base: usize, name: &[u8]) -> Option<usize> {
    let word = |at: usize| (at as *const u32).read_unaligned() as usize;
    if (base as *const u16).read_unaligned() != 0x5a4d {
        return None;
    }
    let optional = base + word(base + 0x3c) + 0x18;
    if (optional as *const u16).read_unaligned() != 0x20b {
        return None;
    }
    let size = word(optional + 0x38);
    let inside = |rva: usize, len: usize| {
        (rva != 0 && rva.checked_add(len).is_some_and(|end| end <= size)).then_some(base + rva)
    };
    let directory = inside(word(optional + 0x70), 0x28)?;
    let count = word(directory + 0x18);
    let functions = word(directory + 0x1c);
    let names = inside(word(directory + 0x20), count.checked_mul(4)?)?;
    let ordinals = inside(word(directory + 0x24), count.checked_mul(2)?)?;
    (0..count).find_map(|n| {
        let text = inside(word(names + n * 4), name.len() + 1)?;
        let text = std::slice::from_raw_parts(text as *const u8, name.len() + 1);
        if &text[..name.len()] != name || text[name.len()] != 0 {
            return None;
        }
        let ordinal = usize::from(((ordinals + n * 2) as *const u16).read_unaligned());
        inside(word(inside(functions + ordinal * 4, 4)?), 16)
    })
}

unsafe fn hook_module(base: usize) -> String {
    if HOOKED.swap(true, Ordering::AcqRel) {
        return "embed scripts: already hooked".to_owned();
    }
    let Some(target) = export(base, EXPORT) else {
        return format!("embed scripts: {MODULE} has no environment export");
    };
    match Hook::install(target, create_environment as *const () as usize, &CREATE_ENVIRONMENT) {
        Ok(hook) => {
            std::mem::forget(hook);
            "embed scripts: hooked the web view environment".to_owned()
        }
        Err(error) => format!("embed scripts: hook failed: {error}"),
    }
}

#[repr(C)]
struct UnicodeText {
    bytes: u16,
    capacity: u16,
    text: *const u16,
}

#[repr(C)]
struct LoadedModule {
    flags: u32,
    full_name: *const UnicodeText,
    base_name: *const UnicodeText,
    base: usize,
    size: u32,
}

unsafe extern "system" fn module_loaded(reason: u32, module: *const LoadedModule, _: *mut c_void) {
    const LOADED: u32 = 1;
    if reason != LOADED || module.is_null() || HOOKED.load(Ordering::Acquire) {
        return;
    }
    let name = &*(*module).base_name;
    let name = std::slice::from_raw_parts(name.text, usize::from(name.bytes / 2));
    if name.len() == MODULE.len()
        && name
            .iter()
            .zip(MODULE.bytes())
            .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
    {
        crate::log(&hook_module((*module).base));
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn wait_for_module() -> Result<(), String> {
    if WAITING.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    // SAFETY: plain lookups by name. A loaded runtime stays mapped while Phoenix has web views. The notification's
    // types are the ones ntdll documents, and it is never unregistered.
    unsafe {
        let loaded = GetModuleHandleW(wide(MODULE).as_ptr());
        if !loaded.is_null() {
            crate::log(&hook_module(loaded as usize));
            return Ok(());
        }
        let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
        let register = GetProcAddress(ntdll, c"LdrRegisterDllNotification".as_ptr().cast());
        if register.is_null() {
            return Err("ntdll has no LdrRegisterDllNotification".to_owned());
        }
        type Notify = unsafe extern "system" fn(u32, *const LoadedModule, *mut c_void);
        let register: extern "system" fn(u32, Notify, *mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(register);
        let mut cookie = std::ptr::null_mut();
        if register(0, module_loaded, std::ptr::null_mut(), &mut cookie) < 0 {
            return Err("the module notification was refused".to_owned());
        }
    }
    Ok(())
}

fn set_embed_script(args: &Value) -> Result<Value, String> {
    let id = args[0].as_str().ok_or("setEmbedScript expects an id")?;
    let mut scripts = SCRIPTS.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(script) = args[1].as_str() else {
        scripts.remove(id);
        return Ok(Value::Bool(true));
    };
    if script.len() > LONGEST_SCRIPT || script.contains('\0') || scripts.len() >= MOST_SCRIPTS {
        return Err("setEmbedScript: the script is not usable".to_owned());
    }
    scripts.insert(id.to_owned(), wide(script));
    drop(scripts);
    wait_for_module()?;
    Ok(Value::Bool(true))
}

pub fn install() -> String {
    natives::register("setEmbedScript", set_embed_script);
    "embed scripts: ready".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_export_from_mapped_headers() {
        // SAFETY: kernel32 is always loaded.
        unsafe {
            let kernel = GetModuleHandleW(wide("kernel32.dll").as_ptr());
            let expected = GetProcAddress(kernel, c"GetModuleHandleW".as_ptr().cast()) as usize;
            assert_eq!(export(kernel as usize, b"GetModuleHandleW"), Some(expected));
            assert_eq!(export(kernel as usize, b"GetModuleHandleWithNoName"), None);
        }
    }

    // What the runtime does: it keeps the handler, then calls it with the object it made.
    #[test]
    fn a_watched_handler_sees_the_result_and_hands_it_on() {
        static SEEN: AtomicUsize = AtomicUsize::new(0);
        static INVOKED: AtomicUsize = AtomicUsize::new(0);
        static OWNERS: AtomicU32 = AtomicU32::new(1);
        unsafe extern "system" fn inner_query(
            this: *mut *const usize,
            id: *const Guid,
            out: *mut *mut c_void,
        ) -> Hresult {
            assert!(*id == CONTROLLER_DONE);
            OWNERS.fetch_add(1, Ordering::Relaxed);
            out.write(this.cast());
            0
        }
        unsafe extern "system" fn inner_owner(_: *mut *const usize) -> u32 {
            OWNERS.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "system" fn inner_release(_: *mut *const usize) -> u32 {
            OWNERS.fetch_sub(1, Ordering::Relaxed) - 1
        }
        unsafe extern "system" fn inner_invoke(_: *mut *const usize, status: Hresult, result: *mut c_void) -> Hresult {
            INVOKED.store(result as usize, Ordering::Relaxed);
            status
        }
        unsafe fn seen(result: *mut c_void) {
            SEEN.store(result as usize, Ordering::Relaxed);
        }
        let vtable = [
            inner_query as *const () as usize,
            inner_owner as *const () as usize,
            inner_release as *const () as usize,
            inner_invoke as *const () as usize,
        ];
        let mut object = vtable.as_ptr();
        // SAFETY: the object above has the four slots a completed handler has.
        let status = unsafe {
            watched((&raw mut object).cast(), CONTROLLER_DONE, seen, |handler| {
                let invoke: extern "system" fn(*mut c_void, Hresult, *mut c_void) -> Hresult =
                    std::mem::transmute(method(handler, INVOKE));
                invoke(handler, 7, 0x1230 as *mut c_void)
            })
        };
        assert_eq!(status, 7);
        assert_eq!(SEEN.load(Ordering::Relaxed), 0x1230);
        assert_eq!(INVOKED.load(Ordering::Relaxed), 0x1230);
        assert_eq!(OWNERS.load(Ordering::Relaxed), 1);
    }
}
