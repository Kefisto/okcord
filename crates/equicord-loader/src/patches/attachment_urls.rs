// Phoenix has the media proxy scale an attached image to the box it is drawn in. FixImagesQuality asks for the image's
// own size instead, or for the uploaded file. The builder and its arguments were first described by PhoeCord
// (GPL-3.0-or-later, hooks/attachment_size.rs). `format!` keeps a length byte in front of every piece of text.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use serde_json::Value;

use super::locate::functions_referencing;
use crate::plugins::natives;
use crate::utils::arguments::{self, Abi};
use crate::utils::hook::Hook;
use crate::utils::image::Image;

const URL_MAX: usize = 2048;
const BUILDER_MAX: usize = 0x1000;
const TEMPLATE: &[u8] = b"\x06width=\xc0\x08&height=";

static BUILD: AtomicUsize = AtomicUsize::new(0);

const AS_BUILT: u8 = 0;
const FULL_SIZE: u8 = 1;
const ORIGINAL: u8 = 2;
static QUALITY: AtomicU8 = AtomicU8::new(AS_BUILT);

// `alloc::string::String` as the builder writes it.
type Text = [usize; 3];
type Build = extern "C-unwind" fn(*mut Text, *const u8, usize, *const [u32; 3], usize, f32, u8, usize, u8, u8) -> usize;

// SAFETY: `out` holds the `String` the builder just wrote.
unsafe fn replace(out: *mut Text, url: &str) {
    let [cap, ptr, _] = out.read();
    if url.len() <= cap {
        std::ptr::copy_nonoverlapping(url.as_ptr(), ptr as *mut u8, url.len());
        (*out)[2] = url.len();
        return;
    }
    let memory = crate::components::gpui::allocate(1, url.len());
    if memory.is_null() {
        return;
    }
    std::ptr::copy_nonoverlapping(url.as_ptr(), memory, url.len());
    out.write([url.len(), memory as usize, url.len()]);
    if cap != 0 {
        super::no_mosaic::deallocate(ptr as *mut u8, cap, 1);
    }
}

extern "C-unwind" fn attachment(
    out: *mut Text,
    url: *const u8,
    url_len: usize,
    size: *const [u32; 3],
    fit: usize,
    scale: f32,
    animated: u8,
    limits: usize,
    provider: u8,
    still: u8,
) -> usize {
    // SAFETY: set before the entry is patched.
    let original: Build = unsafe { std::mem::transmute(BUILD.load(Ordering::Acquire)) };
    let result = original(out, url, url_len, size, fit, scale, animated, limits, provider, still);
    let mode = QUALITY.load(Ordering::Relaxed);
    if mode == AS_BUILT {
        return result;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if url.is_null() || url_len > URL_MAX {
            return;
        }
        // SAFETY: the builder was called with a `&str` and wrote a `String` to `out`.
        let (source, built) = unsafe {
            let [_, ptr, len] = out.read();
            (
                std::slice::from_raw_parts(url, url_len),
                std::slice::from_raw_parts(ptr as *const u8, len),
            )
        };
        let (Ok(source), Ok(built)) = (std::str::from_utf8(source), std::str::from_utf8(built)) else {
            return;
        };
        // SAFETY: an `Option<(u32, u32)>`, or null when Phoenix has none to pass.
        let size = unsafe { size.as_ref() }
            .filter(|size| size[0] == 1)
            .map(|size| (size[1], size[2]));
        if let Some(next) = better(mode, source, size, built) {
            // SAFETY: `out` holds the `String` the builder wrote. `built` is not used past this point.
            unsafe { replace(out, &next) };
        }
    }));
    result
}

// The URL to load in place of the one Phoenix built for an attached image, None to keep it.
fn better(mode: u8, source: &str, size: Option<(u32, u32)>, built: &str) -> Option<String> {
    let path = source.strip_prefix("https://media.discordapp.net/")?;
    let name = path.strip_prefix("attachments/")?.split(['?', '#']).next()?;
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        // The formats Phoenix loads as they were uploaded. It has the others converted.
        "png" | "jpg" | "jpeg" | "gif" | "webp" if mode == ORIGINAL => {
            return Some(format!("https://cdn.discordapp.com/{path}"));
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" => {}
        _ => return None,
    }
    let (width, height) = size.filter(|&(width, height)| width > 0 && height > 0)?;
    let (base, query) = built.split_once('?')?;
    if !query.split('&').any(|pair| pair.starts_with("width=")) {
        return None;
    }
    // Larger images are scaled to this many pixels, as FixImagesQuality does on the web.
    const LIMIT: f64 = 2000.0 * 1200.0;
    let pixels = f64::from(width) * f64::from(height);
    let mut kept: Vec<String> = query
        .split('&')
        .filter(|pair| !pair.starts_with("width=") && !pair.starts_with("height="))
        .map(str::to_owned)
        .collect();
    if pixels > LIMIT {
        let scale = (pixels / LIMIT).sqrt();
        kept.push(format!("width={}", (f64::from(width) / scale).round()));
        kept.push(format!("height={}", (f64::from(height) / scale).round()));
    }
    let separator = if kept.is_empty() { "" } else { "?" };
    Some(format!("{base}{separator}{}", kept.join("&")))
}

fn set_quality(args: &Value) -> Result<Value, String> {
    let mode = match args[0].as_str() {
        None => AS_BUILT,
        Some("full") => FULL_SIZE,
        Some("original") => ORIGINAL,
        Some(_) => return Err("expected \"full\", \"original\" or null".to_owned()),
    };
    QUALITY.store(mode, Ordering::Relaxed);
    Ok(Value::Null)
}

fn locate(image: &Image) -> Result<usize, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let found: Vec<usize> = functions_referencing(image, TEMPLATE)
        .into_iter()
        .filter(|&at| {
            image
                .function_bounds(at)
                .is_some_and(|(start, end)| end - start <= BUILDER_MAX)
        })
        .collect();
    let [target] = found[..] else {
        return Err(format!("builder not unique ({} matches)", found.len()));
    };
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("builder"))?;
    // The scale is a float, which has registers of its own in the System V ABI and takes a slot on Windows.
    let forwarded = if abi == Abi::Win64 { 10 } else { 9 };
    arguments::forwards(image, target, forwarded).map_err(|refusal| refusal.describe("builder"))?;
    Ok(target)
}

pub fn install(image: &Image) -> String {
    let target = match locate(image) {
        Ok(target) => target,
        Err(reason) => return format!("attachment urls: {reason}"),
    };
    // SAFETY: `target` starts the only function that formats the size of an attachment, and the detour takes and
    // forwards every argument it reads, with its ABI.
    match unsafe { Hook::install(target, attachment as Build as *const () as usize, &BUILD) } {
        Ok(_) => {
            natives::register("setAttachmentQuality", set_quality);
            format!("attachment urls: hooked at {:#x}", target - image.base)
        }
        Err(err) => format!("attachment urls: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_the_builder() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            crate::utils::pins::Pins::open(&image, "attachment_urls").address("builder", found);
        }
    }

    const SOURCE: &str = "https://media.discordapp.net/attachments/1/2/a.png?ex=1&is=2&hm=3&";

    #[test]
    fn an_attached_image_loads_at_its_own_size() {
        let built = "https://media.discordapp.net/attachments/1/2/a.png?ex=1&format=webp&width=550&height=309";
        assert_eq!(
            better(FULL_SIZE, SOURCE, Some((1920, 1080)), built).as_deref(),
            Some("https://media.discordapp.net/attachments/1/2/a.png?ex=1&format=webp")
        );
        assert_eq!(
            better(FULL_SIZE, SOURCE, Some((4000, 2400)), built).as_deref(),
            Some("https://media.discordapp.net/attachments/1/2/a.png?ex=1&format=webp&width=2000&height=1200")
        );
        assert_eq!(better(FULL_SIZE, SOURCE, None, built), None);
    }

    #[test]
    fn the_original_file_comes_from_the_cdn_unless_phoenix_has_it_converted() {
        assert_eq!(
            better(ORIGINAL, SOURCE, None, "").as_deref(),
            Some("https://cdn.discordapp.com/attachments/1/2/a.png?ex=1&is=2&hm=3&")
        );
        assert_eq!(better(ORIGINAL, &SOURCE.replace(".png", ".avif"), None, ""), None);
    }

    #[test]
    fn videos_and_other_hosts_keep_the_url_phoenix_built() {
        for source in [
            "https://media.discordapp.net/attachments/1/2/a.mp4?ex=1",
            "https://images-ext-1.discordapp.net/external/x/https/example.com/a.png",
            "https://media.discordapp.net/stickers/1.png",
        ] {
            for mode in [FULL_SIZE, ORIGINAL] {
                assert_eq!(
                    better(mode, source, Some((10, 10)), "x?width=1&height=1"),
                    None,
                    "{source}"
                );
            }
        }
    }
}
