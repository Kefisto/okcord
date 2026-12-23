//! The files that wait in a message box. Phoenix keeps them per channel in its client and shows a picture among them
//! under an address of its own, which it resolves to the file on disk. The composer clones that list each time it is
//! drawn, and so does this when a plugin asks for it.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

use crate::patches::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value as Held};
use crate::utils::image::{Callees, Image, Survivors, choose};
use crate::utils::ops::{self, Op, Operand, Reg};
use crate::utils::sys::is_plausible_ptr;

const ADDRESS: &str = "https://upload.libdiscord.invalid/";
const MOST_UPLOADS: usize = 32;
const LONGEST_NAME: usize = 1024;
const LONGEST_PATH: usize = 0x8000;
/// What an empty `Vec` of these starts at, their alignment.
const DANGLING: u64 = 8;

static FOUND: OnceLock<Targets> = OnceLock::new();
static WATCHED: AtomicBool = AtomicBool::new(false);
static SESSION: AtomicU64 = AtomicU64::new(0);
static WAITING: Mutex<Option<HashMap<u64, Vec<Upload>>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Targets {
    /// `client(&(pane, window, cx))` returns an `Arc` of the pane's client.
    client: usize,
    /// `uploads(&mut Vec, &Arc<Client>, channel)`.
    uploads: usize,
    drop: usize,
    /// The number of this run in the addresses, in the client.
    session: usize,
    fields: Fields,
}

/// Where an upload keeps what is read of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fields {
    stride: usize,
    id: usize,
    name: usize,
    /// 1, then the width and the height, for a picture that was measured.
    size: usize,
    /// 1, then an `Arc` that holds the path at `path`, for a file on disk.
    source: usize,
    path: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Upload {
    id: u64,
    name: String,
    size: Option<[u32; 2]>,
    path: Option<String>,
}

unsafe fn text(at: *const u8, longest: usize) -> Option<String> {
    // SAFETY: the caller hands the address of a pointer and a length.
    let [pointer, len] = unsafe { at.cast::<[usize; 2]>().read_unaligned() };
    if !(0x10000..1 << 47).contains(&pointer) || len > longest {
        return None;
    }
    // SAFETY: as above, and the list that owns the text is alive.
    let bytes = unsafe { std::slice::from_raw_parts(pointer as *const u8, len) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}

impl Fields {
    /// # Safety
    ///
    /// `upload` is a live upload of Phoenix's.
    unsafe fn read(&self, upload: *const u8) -> Option<Upload> {
        // SAFETY: the locator read each offset off the function that writes a picture's address, inside the stride.
        unsafe {
            let word = |at: usize| upload.add(at).cast::<u32>().read_unaligned();
            let path = || {
                let source = upload.add(self.source + 8).cast::<usize>().read_unaligned();
                is_plausible_ptr(source).then(|| text((source as *const u8).add(self.path), LONGEST_PATH))?
            };
            Some(Upload {
                id: upload.add(self.id).cast::<u64>().read_unaligned(),
                name: text(upload.add(self.name), LONGEST_NAME)?,
                size: (word(self.size) == 1).then(|| [word(self.size + 4), word(self.size + 8)]),
                path: (word(self.source) == 1).then(path).flatten(),
            })
        }
    }
}

/// Notes the uploads of a composer that was just drawn.
///
/// # Safety
///
/// `cx` is the Context of the ChatPaneView showing `channel`, on the main thread.
pub(crate) unsafe fn remember(channel: u64, cx: usize) {
    let Some(found) = FOUND.get().filter(|_| WATCHED.load(Ordering::Relaxed)) else {
        return;
    };
    let mut list = [0usize, DANGLING as usize, 0];
    // SAFETY: the three functions were matched together in Phoenix's own code, which hands them a Context, the client
    // and the list in this way. The `Arc` is given back, the pane holds another.
    let uploads: Vec<Upload> = unsafe {
        let client: extern "C-unwind" fn(*const [usize; 3]) -> usize = std::mem::transmute(found.client);
        let uploads: extern "C-unwind" fn(*mut [usize; 3], *const usize, u64) = std::mem::transmute(found.uploads);
        let drop: extern "C-unwind" fn(*mut [usize; 3]) = std::mem::transmute(found.drop);
        let client = client(&[0, 0, cx]);
        if !is_plausible_ptr(client) {
            return;
        }
        SESSION.store(
            (client as *const u8).add(found.session).cast::<u64>().read(),
            Ordering::Relaxed,
        );
        uploads(&mut list, &client, channel);
        AtomicU64::from_ptr(client as *mut u64).fetch_sub(1, Ordering::Release);
        let [_, first, len] = list;
        let read = if is_plausible_ptr(first) && len <= MOST_UPLOADS {
            (0..len)
                .filter_map(|n| found.fields.read((first + n * found.fields.stride) as *const u8))
                .collect()
        } else {
            Vec::new()
        };
        drop(&mut list);
        read
    };
    let count = uploads.len();
    let mut waiting = WAITING.lock().unwrap_or_else(|error| error.into_inner());
    let known = waiting.get_or_insert_default();
    let changed = known.get(&channel).map_or(count > 0, |known| *known != uploads);
    if count == 0 {
        known.remove(&channel);
    } else if changed {
        known.insert(channel, uploads);
    }
    drop(waiting);
    if changed {
        crate::bridge::dispatch_event(
            "equicord:draft-uploads",
            json!({ "channelId": channel.to_string(), "count": count }),
        );
    }
}

/// The address Phoenix resolves to the file: the number of this run in hex, then the upload.
fn address(session: u64, upload: u64) -> String {
    format!("{ADDRESS}{session:x}/{upload}")
}

fn draft_uploads(args: &Value) -> Result<Value, String> {
    let channel = super::id(&args[0]).ok_or("draftUploads: argument 1 is not a Discord id")?;
    let waiting = WAITING.lock().unwrap_or_else(|error| error.into_inner());
    let uploads = waiting
        .as_ref()
        .and_then(|waiting| waiting.get(&channel))
        .cloned()
        .unwrap_or_default();
    drop(waiting);
    let session = SESSION.load(Ordering::Relaxed);
    Ok(uploads
        .into_iter()
        .map(|upload| {
            json!({
                "id": upload.id.to_string(),
                "filename": upload.name,
                "url": address(session, upload.id),
                "size": upload.path.and_then(|path| std::fs::metadata(path).ok()).map_or(0, |file| file.len()),
                "width": upload.size.map(|[width, _]| width),
                "height": upload.size.map(|[_, height]| height),
            })
        })
        .collect())
}

/// `address(&mut out, message, &upload, ..)` writes the address of an upload that is a picture, and asks for all that is
/// read here on the way.
fn fields(image: &Image, stride: usize) -> Result<Fields, String> {
    let writers = image
        .literal_slice_refs(ADDRESS.as_bytes())
        .into_iter()
        .flat_map(|slice| image.lea_refs(slice))
        .filter_map(|site| image.function_bounds(site));
    choose(writers, Survivors::Agree, |(start, end)| {
        let (mut words, mut halves, mut ones) = (Vec::new(), Vec::new(), Vec::new());
        let (mut name, mut accessor) = (None, None);
        flow::walk::<()>(image, start, end, |insn, state| {
            let field = |mem| match state.address(mem, 0) {
                Held::Offset {
                    from: Holder::Argument(2),
                    offset,
                } => Some(offset as usize),
                _ => None,
            };
            match insn.op {
                Op::Load { mem, size: 8, .. } => words.extend(field(mem)),
                Op::Load { mem, size: 4, .. } => halves.extend(field(mem)),
                Op::Compare {
                    lhs: Operand::Mem(mem),
                    rhs: Operand::Imm(1),
                } => ones.extend(field(mem)),
                Op::Call(target) => {
                    let loaded = |n| match state.argument(n) {
                        Held::Loaded {
                            from: Holder::Argument(2),
                            offset,
                            size: 8,
                        } => Some(offset as usize),
                        _ => None,
                    };
                    if let (Some(pointer), Some(len)) = (loaded(0), loaded(1))
                        && len == pointer + 8
                    {
                        name = Some(pointer);
                    }
                    if let Held::Offset {
                        from: Holder::Argument(2),
                        offset,
                    } = state.argument(0)
                    {
                        accessor = super::called(image, target).map(|callee| (offset as usize, callee));
                    }
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        let name = name.ok_or("it reads no name")?;
        words.retain(|&at| at != name && at != name + 8);
        words.sort_unstable();
        words.dedup();
        let size = ones
            .iter()
            .copied()
            .find(|&one| halves.contains(&(one + 4)) && halves.contains(&(one + 8)))
            .ok_or("it reads no size")?;
        let (kept, accessor) = accessor.ok_or("it reads no path")?;
        let source = kept.wrapping_sub(8);
        if !ones.contains(&source) {
            return Err("its path is always there".to_owned());
        }
        let [id] = words[..] else {
            return Err(format!("its id is one of {words:x?}"));
        };
        let fields = Fields {
            stride,
            id,
            name,
            size,
            source,
            path: path(image, accessor).ok_or("its path is not read out of an Arc")?,
        };
        if [id + 8, name + 16, size + 12, source + 16]
            .iter()
            .any(|&end| end > stride)
        {
            return Err(format!("{fields:x?} do not fit"));
        }
        Ok(fields)
    })
    .named("address of an upload")
}

/// Where the `Arc` behind the accessor's argument keeps a text: it loads the `Arc`, then the pointer and the length.
fn path(image: &Image, accessor: usize) -> Option<usize> {
    const REACH: usize = 0x10;
    let code = ops::code(image, accessor, accessor + REACH);
    let loads: Vec<(Reg, Option<Reg>, usize)> = code
        .iter()
        .take_while(|insn| !matches!(insn.op, Op::Return))
        .map(|insn| match insn.op {
            Op::Load { dst, mem, size: 8, .. } => Some((dst, mem.base, mem.accessed() as usize)),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let [(arc, _, 0), (_, first, pointer), (_, second, len)] = loads[..] else {
        return None;
    };
    (first == Some(arc) && second == Some(arc) && len == pointer + 8).then_some(pointer)
}

/// The clone of a channel's uploads: under a lock it finds the channel, and leaves an empty list where there is none.
/// Gives how far apart the client keeps them.
fn is_clone(image: &Image, function: usize) -> Option<usize> {
    const LARGEST: usize = 0x400;
    const SMALLEST_UPLOAD: usize = 0x200;
    let (start, end) = image.function_bounds(function)?;
    if start != function || end - start > LARGEST {
        return None;
    }
    let (mut stride, mut kind, mut empty) = (None, false, [false; 3]);
    let mut fourth = false;
    let fourth_argument = flow::argument_registers(arguments::abi(image).ok()?)[3];
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Multiply {
                by: Operand::Imm(by), ..
            } if by as usize >= SMALLEST_UPLOAD => stride = Some(by as usize),
            Op::Compare {
                lhs: Operand::Mem(_),
                rhs: Operand::Imm(0),
            } => kind = true,
            Op::Store { src, mem, size: 8, .. } => {
                if let Held::Offset {
                    from: Holder::Argument(0),
                    offset: offset @ (0 | 8 | 16),
                } = state.address(mem, 0)
                {
                    let wanted = if offset == 8 { DANGLING } else { 0 };
                    empty[offset as usize / 8] |= state.operand(src) == Held::Constant(wanted);
                }
                if state.address(mem, 0) == Held::Argument(0) {
                    empty[0] |= state.operand(src) == Held::Constant(0);
                }
            }
            _ => {}
        }
        fourth |= insn.reads & fourth_argument.bit() != 0 && state.value(fourth_argument) == Held::Argument(3);
        ControlFlow::Continue(())
    });
    stride.filter(|_| kind && empty == [true; 3] && !fourth)
}

/// How far apart the uploads in the cloned list are. The client keeps more behind each one than the clone copies.
fn cloned_size(image: &Image, uploads: usize, kept: usize) -> Result<usize, String> {
    let sizes: Vec<usize> = image
        .callees(uploads, Callees::CALLS)
        .into_iter()
        .filter_map(|callee| {
            let (start, end) = image.function_bounds(callee)?;
            let (steps, mut copies) = (steps(image, callee), Vec::new());
            flow::walk::<()>(image, start, end, |insn, state| {
                if matches!(insn.op, Op::Call(_))
                    && let Held::Constant(len) = state.argument(2)
                {
                    copies.push(len as usize);
                }
                ControlFlow::Continue(())
            });
            copies.retain(|len| steps.contains(len));
            steps.contains(&kept).then_some(copies)
        })
        .flatten()
        .collect();
    match sizes[..] {
        [one] if one <= kept => Ok(one),
        _ => Err(format!("the size of a cloned upload is one of {sizes:x?}")),
    }
}

/// What a function adds to its registers.
fn steps(image: &Image, function: usize) -> Vec<usize> {
    let Some((start, end)) = image.function_bounds(function) else {
        return Vec::new();
    };
    ops::code(image, start, end)
        .iter()
        .filter_map(|insn| match insn.op {
            Op::Add { imm, .. } => usize::try_from(imm).ok(),
            _ => None,
        })
        .collect()
}

/// What Phoenix calls most with a list it just got, which only frees it.
fn locate_drop(image: &Image, uploads: usize) -> Result<usize, String> {
    let mut uses: HashMap<usize, usize> = HashMap::new();
    let callers: std::collections::BTreeSet<(usize, usize)> = image
        .callers(uploads)
        .into_iter()
        .filter_map(|site| image.function_bounds(site))
        .collect();
    for (start, end) in callers {
        let (mut lists, mut freed) = (Vec::new(), std::collections::BTreeSet::new());
        flow::walk::<()>(image, start, end, |insn, state| {
            if let Op::Call(target) = insn.op
                && let Held::Stack(list) = state.argument(0)
                && let Some(callee) = super::called(image, target)
            {
                if callee == uploads {
                    lists.push(list);
                } else if lists.contains(&list) {
                    freed.insert(callee);
                }
            }
            ControlFlow::Continue(())
        });
        for callee in freed {
            *uses.entry(callee).or_default() += 1;
        }
    }
    let mut ranked: Vec<(usize, usize)> = uses.into_iter().map(|(callee, count)| (count, callee)).collect();
    ranked.sort_unstable_by(|a, b| b.cmp(a));
    match ranked[..] {
        [(first, callee), (second, _), ..] if first >= 2 * second => Ok(callee),
        [(_, callee)] => Ok(callee),
        _ => Err("what frees a list of uploads is not clear".to_owned()),
    }
}

/// `client(&(pane, window, cx))`, the first thing the message commands ask with all they got.
fn locate_client(image: &Image) -> Result<usize, String> {
    let runner = super::pane::runner(image)?;
    let (start, end) = image.function_bounds(runner).ok_or("message command has no bounds")?;
    flow::walk(image, start, end, |insn, state| match insn.op {
        Op::Call(target) => {
            ControlFlow::Break(super::called(image, target).filter(|_| state.argument(0) == Held::Argument(0)))
        }
        _ => ControlFlow::Continue(()),
    })
    .flatten()
    .ok_or_else(|| "the message commands ask for no client".to_owned())
}

/// The one word read out of the client while the lock of the uploads is held, where an address is resolved.
fn locate_session(image: &Image) -> Result<usize, String> {
    const REACH: usize = 16;
    let resolvers = functions_referencing(image, ADDRESS.as_bytes())
        .into_iter()
        .flat_map(|parser| image.callers(parser))
        .filter_map(|site| image.function_bounds(site));
    choose(resolvers, Survivors::Agree, |(start, end)| {
        let code = crate::patches::locate::x86_code(image, start, end);
        let locks = |ins: &iced_x86::Instruction| ins.mnemonic() == iced_x86::Mnemonic::Cmpxchg;
        for (index, taken) in code.iter().enumerate().filter(|(_, ins)| locks(ins)) {
            let rest = &code[index + 1..(index + REACH).min(code.len())];
            let Some(given) = rest.iter().position(locks) else {
                continue;
            };
            let base = taken.memory_base();
            let read: Vec<usize> = rest[..given]
                .iter()
                .filter(|ins| {
                    ins.mnemonic() == iced_x86::Mnemonic::Mov
                        && ins.op1_kind() == iced_x86::OpKind::Memory
                        && ins.memory_base() == base
                        && ins.memory_displacement64() > taken.memory_displacement64()
                })
                .map(|ins| ins.memory_displacement64() as usize)
                .collect();
            if let [one] = read[..]
                && rest[given].memory_displacement64() == taken.memory_displacement64()
            {
                return Ok(one);
            }
        }
        Err("it reads no number of this run".to_owned())
    })
    .named("resolver of upload addresses")
}

fn locate(image: &Image) -> Result<Targets, String> {
    let composers = image.functions_in_file(b"chat/composer.rs");
    let mut callees: Vec<usize> = composers
        .iter()
        .flat_map(|&(start, _)| image.callees(start, Callees::CALLS))
        .collect();
    callees.sort_unstable();
    callees.dedup();
    let (uploads, kept) = choose(callees, Survivors::One, |callee| {
        is_clone(image, callee)
            .map(|kept| (callee, kept))
            .ok_or_else(|| "it clones no list".to_owned())
    })
    .named("uploads of a channel")?;
    let stride = cloned_size(image, uploads, kept)?;
    let drop = locate_drop(image, uploads)?;
    if !image
        .callees(drop, Callees::CALLS)
        .into_iter()
        .any(|callee| steps(image, callee).contains(&stride))
    {
        return Err(format!("what frees the uploads takes none of {stride:#x} bytes"));
    }
    Ok(Targets {
        client: locate_client(image)?,
        uploads,
        drop,
        session: locate_session(image)?,
        fields: fields(image, stride)?,
    })
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let found = locate(image)?;
    for (function, count) in [(found.client, 1), (found.uploads, 3), (found.drop, 1)] {
        arguments::forwards(image, function, count).map_err(|refusal| refusal.describe("uploads"))?;
    }
    let _ = FOUND.set(found);
    natives::register("watchDraftUploads", |args| {
        WATCHED.store(args[0] == true, Ordering::Relaxed);
        *WAITING.lock().unwrap_or_else(|error| error.into_inner()) = None;
        crate::plugin_api::message_decorations::request_redraw();
        Ok(Value::Null)
    });
    natives::register("draftUploads", draft_uploads);
    Ok(format!("at {:#x}", found.uploads - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Offset, Pins, Size};

    #[test]
    fn locates_the_uploads_of_a_message_box() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let found = match locate(&image) {
                Ok(found) => found,
                Err(error) if variable == "EQUICORD_TEST_ELF" => {
                    println!("{variable}: {error}");
                    continue;
                }
                Err(error) => panic!("{variable}: {error}"),
            };
            let at = |function: usize| Address(function - image.base);
            let mut pins = Pins::open(&image, "chat_uploads");
            pins.pin("client", at(found.client));
            pins.pin("uploads", at(found.uploads));
            pins.pin("drop", at(found.drop));
            pins.pin("session_offset", Offset(found.session));
            pins.pin("upload_size", Size(found.fields.stride));
            for (name, offset) in [
                ("id_offset", found.fields.id),
                ("name_offset", found.fields.name),
                ("dimensions_offset", found.fields.size),
                ("source_offset", found.fields.source),
                ("path_offset", found.fields.path),
            ] {
                pins.pin(name, Offset(offset));
            }
        }
    }

    #[test]
    fn the_run_is_written_in_hex() {
        assert_eq!(address(0x1f, 31), "https://upload.libdiscord.invalid/1f/31");
    }

    #[test]
    fn an_upload_is_read_field_by_field() {
        let fields = Fields {
            stride: 80,
            id: 0,
            name: 8,
            size: 24,
            source: 40,
            path: 16,
        };
        let (name, path) = ("a.png", "/tmp/a.png");
        let source = [1usize, 1, path.as_ptr() as usize, path.len()];
        let mut upload = [
            7usize,
            name.as_ptr() as usize,
            name.len(),
            1 | 640 << 32,
            480,
            1,
            source.as_ptr() as usize,
            0,
            0,
            0,
        ];
        // SAFETY: both arrays are laid out as `fields` says.
        let read = |upload: &[usize; 10]| unsafe { fields.read(upload.as_ptr().cast()) }.unwrap();
        assert_eq!(
            read(&upload),
            Upload {
                id: 7,
                name: name.to_owned(),
                size: Some([640, 480]),
                path: Some(path.to_owned()),
            }
        );
        upload[3] = 0;
        upload[5] = 0;
        assert_eq!((read(&upload).size, read(&upload).path), (None, None));
    }
}
