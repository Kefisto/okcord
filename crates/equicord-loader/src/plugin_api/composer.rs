// The chat input keeps its text in a RichTextState entity the chat pane owns. The chat bar's hook on the
// composer builder hands each pane here after it is drawn, and the text is read out of its editor. Phoenix's
// typing call reads the same editor, which is where its offsets come from. Edits go through the replace call
// Phoenix's Paste as Plain Text makes, inside an update of the editor on the main thread.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::api::{gateway, state};
use crate::patches::locate::functions_referencing;
use crate::patches::open_channel::{self, Vtable};
use crate::plugin_api::{extensions, notifications};
use crate::plugins::natives;
use crate::utils::flow::{self, Holder};
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{self, Mem, Op, Operand, Target};

const EDITOR_TYPE: &[u8] = b"mana_gpui::components::rich_text::state::RichTextState";
const PASTE_PLAIN_ID: &[u8] = b"paste-as-plain-text";
const TEXT_LIMIT: usize = 32 << 10;
const MOST_CHANNELS: usize = 512;
const MOST_PANES: usize = 8;
const MOST_EDITS: usize = 16;
const MOST_FILES: usize = 10;
// Only named when an update fails.
const PANE: &str = "ChatPaneView";

#[derive(Debug)]
struct Fields {
    editor: usize,
    lookup: usize,
    entities: usize,
    text: usize,
}

#[derive(Debug)]
struct Edits {
    replace: usize,
    marked_tag: usize,
    marked: usize,
    selection: usize,
}

#[derive(Clone)]
struct Draft {
    text: String,
    timestamp: u64,
}

struct Pane {
    channel: u64,
    handle: [u64; 4],
    // The chat pane itself, from its Context.
    pane: [u64; 4],
    seen: Instant,
}

enum Edit {
    Insert(String),
    Set(String),
    /// Puts the text in place of `found`, when that is still at `start`.
    Replace {
        start: usize,
        found: String,
        text: String,
    },
}

struct Job {
    edit: Edit,
    handle: [u64; 4],
}

static FIELDS: OnceLock<Fields> = OnceLock::new();
static EDITS: OnceLock<Edits> = OnceLock::new();
static DRAFTS: LazyLock<Mutex<HashMap<u64, Draft>>> = LazyLock::new(Mutex::default);
static PANES: LazyLock<Mutex<HashMap<u64, Pane>>> = LazyLock::new(Mutex::default);
static SELECTION: Mutex<(u64, usize, usize)> = Mutex::new((0, 0, 0));
static WAITING: AtomicUsize = AtomicUsize::new(0);

struct Attach {
    paths: Vec<PathBuf>,
    handle: [u64; 4],
}

static IN_PANE: Vtable = Vtable {
    drop: 0,
    size: size_of::<Attach>(),
    align: align_of::<Attach>(),
    call: [in_pane as *const c_void; 3],
};

static IN_EDITOR: Vtable = Vtable {
    drop: 0,
    size: size_of::<Job>(),
    align: align_of::<Job>(),
    call: [in_editor as *const c_void; 3],
};

fn loaded(value: flow::Value, holder: Holder) -> Option<(i64, u8)> {
    match value {
        flow::Value::Loaded { from, offset, size } if from == holder => Some((offset, size)),
        _ => None,
    }
}

fn locate(image: &Image) -> Result<Fields, String> {
    let mut entries: Vec<usize> = image
        .functions_at_column(b"ops/typing.rs", 14)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    entries.dedup();
    let [entry] = entries[..] else {
        return Err(format!("typing entry not unique ({} matches)", entries.len()));
    };
    let named = functions_referencing(image, EDITOR_TYPE);
    let mut found: Vec<Fields> = image
        .callers(entry)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .filter(|caller| named.contains(caller))
        .filter_map(|caller| {
            // `lookup(app + entities, [pane + editor], [pane + editor + 4])` finds the RichTextState, and the text's
            // pointer and length are the first two words loaded out of it.
            let (start, end) = image.function_bounds(caller)?;
            let mut entities = None;
            let mut call: Option<(usize, usize, usize)> = None;
            let mut text = None;
            flow::walk(image, start, end, |insn, state| {
                match (insn.op, call) {
                    (Op::Add { src, imm, .. }, None)
                        if loaded(state.value(src), Holder::Argument(1)) == Some((0, 8)) =>
                    {
                        entities = Some(imm as usize);
                    }
                    (Op::Call(target), None) => {
                        let target = match target {
                            Target::Direct(at) => Some(at),
                            Target::Slot(slot) => image.slot(slot, Slots::InImage),
                            Target::Register(_) | Target::Memory(_) => None,
                        };
                        if let (Some(target), Some((editor, 4)), Some((high, 4)), Some(entities)) = (
                            target,
                            loaded(state.argument(1), Holder::Argument(0)),
                            loaded(state.argument(2), Holder::Argument(0)),
                            entities,
                        ) && high == editor + 4
                        {
                            call = Some((target, editor as usize, entities));
                        }
                    }
                    (Op::Load { mem, size: 8, .. }, Some((lookup, ..))) => {
                        let Some((offset, 8)) = loaded(state.load(mem, 0, 8), Holder::Returned(Some(lookup))) else {
                            return ControlFlow::Continue(());
                        };
                        match text {
                            Some(pointer) if offset == pointer + 8 => return ControlFlow::Break(()),
                            _ => text = Some(offset),
                        }
                    }
                    _ => {}
                }
                ControlFlow::Continue(())
            })?;
            let (lookup, editor, entities) = call?;
            Some(Fields {
                editor,
                lookup,
                entities,
                text: text? as usize,
            })
        })
        .collect();
    if found.len() != 1 {
        return Err(format!("the chat pane's typing call is in {} functions", found.len()));
    }
    Ok(found.remove(0))
}

fn locate_edits(image: &Image, text: usize) -> Result<Edits, String> {
    let sites: Vec<usize> = image
        .find(PASTE_PLAIN_ID)
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [site] = sites[..] else {
        return Err(format!("paste-as-plain-text id not unique ({} matches)", sites.len()));
    };
    let menu = image
        .function_start(site)
        .ok_or("the paste-as-plain-text id is in no function")?;
    // The menu takes the handler's address just before the row's id, the ELF out of its GOT.
    let handler = ops::code(image, menu, site)
        .into_iter()
        .filter_map(|insn| match insn.op {
            Op::Address { target, .. } => Some(target),
            Op::Load {
                mem: Mem { base: None, offset, .. },
                size: 8,
                ..
            } => image.read_uint(offset as usize, 8),
            _ => None,
        })
        .rfind(|&target| image.function_start(target) == Some(target))
        .ok_or("no handler before the paste-as-plain-text id")?;
    // It replaces the marked range when the tag is set and the selection otherwise, `(state, start, end, ...)`.
    let (start, end) = image
        .function_bounds(handler)
        .ok_or("the paste handler has no bounds")?;
    let mut fields = Vec::new();
    let mut tag = None;
    let edits = flow::walk(image, start, end, |insn, state| {
        match insn.op {
            Op::Add { src, imm, .. } if state.value(src) == flow::Value::Argument(0) => fields.push(imm as usize),
            Op::Compare {
                lhs: Operand::Mem(mem),
                rhs: Operand::Imm(0),
            } => {
                if let Some((offset, _)) = loaded(state.load(mem, 0, 1), Holder::Argument(0)) {
                    tag = Some(offset as usize);
                }
            }
            Op::Call(Target::Direct(replace)) => {
                fields.sort_unstable();
                if state.argument(0) == flow::Value::Argument(0)
                    && let Some(marked_tag) = tag
                    && let [marked, marked_end, selection, selection_end] = fields[..]
                    && marked == marked_tag + 8
                    && marked_end == marked + 8
                    && selection_end == selection + 8
                {
                    return ControlFlow::Break(Edits {
                        replace,
                        marked_tag,
                        marked,
                        selection,
                    });
                }
                fields.clear();
                tag = None;
            }
            _ => {}
        }
        ControlFlow::Continue(())
    })
    .ok_or("Paste as Plain Text does not pick a range and replace it")?;
    let (start, end) = image
        .function_bounds(edits.replace)
        .ok_or("the replace call has no bounds")?;
    let mut loads = Vec::new();
    flow::walk(image, start, end, |insn, state| {
        if let Op::Load { mem, size: 8, .. } = insn.op
            && let Some((offset, 8)) = loaded(state.load(mem, 0, 8), Holder::Argument(0))
        {
            loads.push(offset as usize);
        }
        match loads.len() {
            2 => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    });
    if loads != [text, text + 8] {
        return Err(format!(
            "replace at {:#x} loads {loads:#x?} first, not the text at {text:#x}",
            edits.replace - image.base
        ));
    }
    Ok(edits)
}

/// # Safety
///
/// `pane` is the ChatPaneView and `cx` its Context the composer builder was called with, on the main thread.
pub(crate) unsafe fn remember(pane: usize, channel: u64, cx: usize) {
    let Some(fields) = FIELDS.get() else { return };
    if channel == 0 {
        return;
    }
    // SAFETY: the caller's promise. The lookup takes the App's entity map and the two halves of the editor's id,
    // and returns null for a released or leased entity. The text is a String at the located offset, checked before
    // it is read, and the editor is not changed while it is drawn. A Context is the App and then the entity's handle.
    let (handle, pane, bytes, selection) = unsafe {
        let app = (cx as *const usize).read();
        let entity = (cx as *const u64).add(1).cast::<[u64; 4]>().read();
        let handle = ((pane + fields.editor) as *const [u64; 4]).read_unaligned();
        let state = editor_state(fields, app, handle[0]);
        if state.is_null() {
            return;
        }
        let [pointer, len] = (state.add(fields.text) as *const [usize; 2]).read_unaligned();
        if len > TEXT_LIMIT || pointer == 0 && len != 0 {
            return;
        }
        let selection = EDITS.get().map(|edits| {
            let [start, end] = (state.add(edits.selection) as *const [usize; 2]).read_unaligned();
            (start.min(end).min(len), start.max(end).min(len))
        });
        let bytes = if len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(pointer as *const u8, len)
        };
        (handle, entity, bytes, selection)
    };
    let switched = {
        let mut panes = PANES.lock().unwrap_or_else(|error| error.into_inner());
        if panes.len() >= MOST_PANES && !panes.contains_key(&handle[0]) {
            panes.clear();
        }
        let seen = Instant::now();
        panes
            .insert(
                handle[0],
                Pane {
                    channel,
                    handle,
                    pane,
                    seen,
                },
            )
            .is_none_or(|pane| pane.channel != channel)
    };
    note_draft(channel, bytes, switched);
    if let Some((start, end)) = selection {
        note_selection(channel, bytes, start, end);
    }
}

fn note_draft(channel: u64, bytes: &[u8], switched: bool) {
    let mut drafts = DRAFTS.lock().unwrap_or_else(|error| error.into_inner());
    let changed = drafts
        .get(&channel)
        .map_or(!bytes.is_empty(), |draft| draft.text.as_bytes() != bytes);
    if !changed && !switched {
        return;
    }
    if changed && !drafts.contains_key(&channel) && drafts.len() >= MOST_CHANNELS {
        drafts.retain(|_, draft| !draft.text.is_empty());
        if drafts.len() >= MOST_CHANNELS {
            return;
        }
    }
    let text = String::from_utf8_lossy(bytes).into_owned();
    let data = json!({ "channelId": channel.to_string(), "draft": text }).to_string();
    if changed {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        drafts.insert(channel, Draft { text, timestamp });
    }
    drop(drafts);
    gateway::emit("equicord:draft-change", &data);
}

fn note_selection(channel: u64, bytes: &[u8], start: usize, end: usize) {
    {
        let mut last = SELECTION.lock().unwrap_or_else(|error| error.into_inner());
        if *last == (channel, start, end) {
            return;
        }
        *last = (channel, start, end);
    }
    let selected = String::from_utf8_lossy(&bytes[start..end]);
    gateway::emit(
        "equicord:draft-selection",
        &json!({ "channelId": channel.to_string(), "start": start, "selected": selected }).to_string(),
    );
}

/// # Safety
///
/// `app` is the App, on the main thread.
unsafe fn editor_state(fields: &Fields, app: usize, id: u64) -> *mut u8 {
    // SAFETY: the caller's promise. The lookup takes the App's entity map and the two halves of the editor's id,
    // and returns null for a released or leased entity.
    unsafe {
        let lookup: extern "C-unwind" fn(usize, u32, u32) -> *mut u8 = std::mem::transmute(fields.lookup);
        lookup(app + fields.entities, id as u32, (id >> 32) as u32)
    }
}

/// Whether the entity `id` is still there. Phoenix panics when a released one is updated.
///
/// # Safety
///
/// `app` is Phoenix's App on its main thread.
pub(crate) unsafe fn is_live(app: *mut c_void, id: u64) -> bool {
    // SAFETY: the caller's promise.
    FIELDS
        .get()
        .is_some_and(|fields| !unsafe { editor_state(fields, app as usize, id) }.is_null())
}

fn drafts() -> HashMap<u64, Draft> {
    let folder = |variable| {
        std::env::var_os(variable)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    };
    let roots = if let Some(root) = folder("LIBDISCORD_ROAMING_DIR") {
        vec![Some(root)]
    } else {
        vec![
            #[cfg(windows)]
            folder("APPDATA").map(|appdata| appdata.join("DiscordPhoenix")),
            #[cfg(target_os = "linux")]
            folder("XDG_DATA_HOME")
                .or_else(|| Some(folder("HOME")?.join(".local/share")))
                .map(|data| data.join("discord-phoenix")),
            #[cfg(target_os = "macos")]
            folder("HOME").map(|home| home.join("Library/Application Support/discord-phoenix")),
            crate::phoenix_home(),
        ]
    };
    let saved = state::query("me", "", "")["id"]
        .as_str()
        .and_then(|id| id.parse::<u64>().ok())
        .and_then(|user| {
            roots.into_iter().flatten().find_map(|root| {
                std::fs::read_to_string(root.join("accounts").join(user.to_string()).join("drafts.json")).ok()
            })
        });
    let live = DRAFTS.lock().unwrap_or_else(|error| error.into_inner());
    merge_drafts(saved.as_deref().unwrap_or_default(), &live)
}

fn merge_drafts(saved: &str, live: &HashMap<u64, Draft>) -> HashMap<u64, Draft> {
    let mut drafts = HashMap::new();
    if let Ok(Value::Object(saved)) = serde_json::from_str(saved) {
        drafts.extend(saved.into_iter().filter_map(|(key, draft)| {
            let channel = key.strip_suffix(":0")?.parse().ok()?;
            let text = draft["draft"].as_str()?.to_owned();
            Some((
                channel,
                Draft {
                    text,
                    timestamp: draft["timestamp_ms"].as_u64()?,
                },
            ))
        }));
    }
    for (channel, draft) in live {
        if drafts
            .get(channel)
            .is_none_or(|saved| saved.text != draft.text && saved.timestamp <= draft.timestamp)
        {
            drafts.insert(*channel, draft.clone());
        }
    }
    drafts
}

unsafe extern "C-unwind" fn in_editor(job: *const Job, state: *mut u8, _vtable: *const c_void, app: *mut c_void) {
    let Some(edits) = EDITS.get() else { return };
    // SAFETY: edit() keeps the job alive for the update and Phoenix leases the RichTextState to this closure. The
    // Context is the App and the editor's handle, and the range fields hold byte offsets that replace clamps.
    unsafe {
        let Job { edit, handle } = &*job;
        let [id, counts, low, high] = *handle;
        let mut cx = [app as u64, id, counts, low, high];
        let (text, start, end) = match edit {
            Edit::Set(text) => (text, 0, usize::MAX),
            Edit::Replace { start, found, text } => {
                let Some(fields) = FIELDS.get() else { return };
                let [pointer, len] = (state.add(fields.text) as *const [usize; 2]).read_unaligned();
                let end = start + found.len();
                if pointer == 0
                    || end > len
                    || std::slice::from_raw_parts((pointer + start) as *const u8, found.len()) != found.as_bytes()
                {
                    return;
                }
                (text, *start, end)
            }
            Edit::Insert(text) => {
                let range = match state.add(edits.marked_tag).read() {
                    0 => edits.selection,
                    _ => edits.marked,
                };
                let [start, end] = (state.add(range) as *const [usize; 2]).read_unaligned();
                (text, start, end)
            }
        };
        let replace: extern "C-unwind" fn(*mut u8, usize, usize, *const u8, usize, u8, u8, *mut [u64; 5]) =
            std::mem::transmute(edits.replace);
        // The two flags Paste as Plain Text passes: no newline handling, and keep the protected ranges.
        replace(state, start, end, text.as_ptr(), text.len(), 0, 1, &mut cx);
    }
}

pub(crate) fn editor_offset() -> Option<usize> {
    FIELDS.get().map(|fields| fields.editor)
}

fn attachments() -> PathBuf {
    crate::home().join("cache").join("attachments")
}

// Phoenix reads a file when its message is sent, so another client that runs may still need its own for a while.
fn clear_attachments(own: &std::path::Path) {
    const KEPT: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    let _ = std::fs::remove_dir_all(own);
    for folder in std::fs::read_dir(attachments()).into_iter().flatten().flatten() {
        let age = folder
            .metadata()
            .and_then(|data| data.modified())
            .ok()
            .and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age > KEPT) {
            let _ = std::fs::remove_dir_all(folder.path());
        }
    }
}

/// `attachFiles([[name, base64], ...])`: adds files to the message box, as if they were picked.
pub(crate) fn attach_files(args: &Value) -> Result<Value, String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let files = args[0]
        .as_array()
        .filter(|files| (1..=MOST_FILES).contains(&files.len()))
        .ok_or("attachFiles expects 1 to 10 files")?;
    let channel = extensions::live_context().channel_id;
    let handle = PANES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .values()
        .filter(|pane| pane.channel == channel)
        .max_by_key(|pane| pane.seen)
        .map(|pane| pane.pane)
        .ok_or("the open channel has no chat input")?;
    let root = attachments().join(std::process::id().to_string());
    if NEXT.load(Ordering::Relaxed) == 0 {
        clear_attachments(&root);
    }
    let mut paths = Vec::new();
    for file in files {
        let name = file[0]
            .as_str()
            .filter(|name| {
                !name.is_empty() && name.len() <= 200 && !name.contains(['/', '\\', ':', '\0']) && *name != ".."
            })
            .ok_or("a file has no usable name")?;
        let bytes = crate::bridge::b64_decode(file[1].as_str().ok_or("a file has no content")?);
        let folder = root.join(NEXT.fetch_add(1, Ordering::Relaxed).to_string());
        let path = folder.join(name);
        std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::write(&path, bytes))
            .map_err(|error| format!("a file could not be written: {error}"))?;
        paths.push(path);
    }
    let queued = notifications::run_on_app(move |app| {
        let (Some(fields), Some(update)) = (FIELDS.get(), open_channel::update_entity()) else {
            return;
        };
        // SAFETY: run_on_app runs this on the main thread with the App. The lookup answers null for a closed pane.
        if unsafe { editor_state(fields, app as usize, handle[0]) }.is_null() {
            return crate::log("composer: the chat closed before its files were added");
        }
        let mut job = Attach { paths, handle };
        // SAFETY: as in edit(), with the chat pane's own handle from its Context.
        unsafe {
            let update: extern "C-unwind" fn(
                *mut c_void,
                *const [u64; 4],
                *const u8,
                usize,
                *mut Attach,
                *const Vtable,
            ) = std::mem::transmute(update);
            update(app, &handle, PANE.as_ptr(), PANE.len(), &mut job, &IN_PANE);
        }
    });
    if !queued {
        return Err("nothing runs on the main thread yet".to_owned());
    }
    Ok(Value::Bool(true))
}

unsafe extern "C-unwind" fn in_pane(job: *mut Attach, pane: *mut c_void, _vtable: *const c_void, app: *mut c_void) {
    // SAFETY: attach_files() keeps the job alive for the update, and Phoenix leases the pane to this closure.
    let added = unsafe {
        let [id, counts, low, high] = (*job).handle;
        let mut cx = [app as u64, id, counts, low, high];
        crate::patches::auto_zipper::add_files(pane, std::mem::take(&mut (*job).paths), (&raw mut cx).cast())
    };
    if !added {
        crate::log("composer: Phoenix did not take the files");
    }
}

fn text(arg: &Value) -> Result<String, String> {
    arg.as_str()
        .filter(|text| text.len() <= TEXT_LIMIT)
        .map(str::to_owned)
        .ok_or_else(|| "the text is not a string of at most 32 KiB".to_owned())
}

fn edit(edit: Edit) -> Result<Value, String> {
    let channel = extensions::live_context().channel_id;
    let handle = {
        let panes = PANES.lock().unwrap_or_else(|error| error.into_inner());
        panes
            .values()
            .filter(|pane| pane.channel == channel)
            .max_by_key(|pane| pane.seen)
            .or_else(|| panes.values().max_by_key(|pane| pane.seen))
            .map(|pane| pane.handle)
            .ok_or("no chat input was drawn yet")?
    };
    if WAITING.fetch_add(1, Ordering::AcqRel) >= MOST_EDITS {
        WAITING.fetch_sub(1, Ordering::AcqRel);
        return Err("too many chat input edits are waiting".to_owned());
    }
    let mut job = Job { edit, handle };
    let queued = notifications::run_on_app(move |app| {
        WAITING.fetch_sub(1, Ordering::AcqRel);
        let (Some(fields), Some(update)) = (FIELDS.get(), open_channel::update_entity()) else {
            return;
        };
        // SAFETY: run_on_app runs this on the main thread with the App.
        if unsafe { editor_state(fields, app as usize, handle[0]) }.is_null() {
            return crate::log("composer: the chat input closed before an edit ran");
        }
        // SAFETY: the type-erased App::update_entity takes the app, the entity, its type name and a boxed closure's
        // data and vtable. The handle is the pane's own and names a live RichTextState, and the closure only borrows
        // the job.
        unsafe {
            let update: extern "C-unwind" fn(*mut c_void, *const [u64; 4], *const u8, usize, *mut Job, *const Vtable) =
                std::mem::transmute(update);
            update(
                app,
                &handle,
                EDITOR_TYPE.as_ptr(),
                EDITOR_TYPE.len(),
                &mut job,
                &IN_EDITOR,
            );
        }
    });
    if !queued {
        WAITING.fetch_sub(1, Ordering::AcqRel);
        return Err("nothing runs on the main thread yet".to_owned());
    }
    Ok(Value::Null)
}

pub fn install(image: &Image) -> String {
    natives::register("getDraft", |args| {
        let channel: u64 = args[0]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or("getDraft expects a channel id")?;
        Ok(json!(drafts().get(&channel).map_or("", |draft| draft.text.as_str())))
    });
    natives::register("getDrafts", |_| {
        Ok(drafts()
            .iter()
            .filter(|(_, draft)| !draft.text.is_empty())
            .map(|(channel, draft)| {
                json!({ "channelId": channel.to_string(), "draft": draft.text, "timestamp": draft.timestamp })
            })
            .collect())
    });
    if !cfg!(target_arch = "x86_64") {
        return "composer: drafts only from drafts.json, the chat bar hook passes no pane on arm64".to_owned();
    }
    let fields = match locate(image) {
        Ok(fields) => FIELDS.get_or_init(|| fields),
        Err(error) => return format!("composer: drafts only from drafts.json, {error}"),
    };
    let edits = match (locate_edits(image, fields.text), open_channel::update_entity()) {
        (Ok(edits), Some(_)) => {
            let edits = EDITS.get_or_init(|| edits);
            natives::register("insertText", |args| edit(Edit::Insert(text(&args[0])?)));
            natives::register("setDraft", |args| edit(Edit::Set(text(&args[0])?)));
            natives::register("replaceInDraft", |args| {
                let start = args[0].as_u64().filter(|&start| start <= TEXT_LIMIT as u64);
                edit(Edit::Replace {
                    start: start.ok_or("the start is not a byte of the draft")? as usize,
                    found: text(&args[1])?,
                    text: text(&args[2])?,
                })
            });
            format!("edits through {:#x}", edits.replace - image.base)
        }
        (Ok(_), None) => "no edits, update_entity was not found".to_owned(),
        (Err(error), _) => format!("no edits, {error}"),
    };
    format!(
        "composer: reads the editor at pane+{:#x}, text at +{:#x}, {edits}",
        fields.editor, fields.text
    )
}

#[cfg(test)]
mod tests {
    use crate::utils::pins::{Offset, Pins};

    #[test]
    fn a_cleared_input_overrides_its_saved_draft_and_keeps_unopened_channels() {
        let saved = r#"{
            "1:0":{"draft":"old","timestamp_ms":10},
            "2:0":{"draft":"unopened","timestamp_ms":20},
            "3:1":{"draft":"edit","timestamp_ms":30}
        }"#;
        let live = [(
            1,
            super::Draft {
                text: String::new(),
                timestamp: 11,
            },
        )]
        .into();
        let drafts = super::merge_drafts(saved, &live);
        assert!(drafts[&1].text.is_empty());
        assert_eq!(drafts[&2].text, "unopened");
        assert!(!drafts.contains_key(&3));
    }

    #[test]
    fn locates_the_chat_input() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let fields = super::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let mut pins = Pins::open(&image, "composer");
            pins.pin("pane_editor_offset", Offset(fields.editor));
            pins.address("entity_lookup", fields.lookup);
            pins.pin("app_entities_offset", Offset(fields.entities));
            pins.pin("editor_text_offset", Offset(fields.text));
            let edits = super::locate_edits(&image, fields.text).unwrap_or_else(|error| panic!("{variable}: {error}"));
            pins.address("editor_replace", edits.replace);
            pins.pin("editor_marked_tag_offset", Offset(edits.marked_tag));
            pins.pin("editor_marked_offset", Offset(edits.marked));
            pins.pin("editor_selection_offset", Offset(edits.selection));
        }
    }
}
