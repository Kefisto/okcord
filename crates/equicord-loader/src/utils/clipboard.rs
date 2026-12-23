//! The files and the picture on the Windows clipboard.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, RgbaImage};

#[cfg(windows)]
pub use windows_clipboard::{files, holds_files};

/// The `BITMAPINFOHEADER` picture that a screenshot is, as a PNG.
fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    const BITFIELDS: u32 = 3;
    const MOST_PIXELS: usize = 64 << 20;
    let word = |at: usize| Some(u32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
    let (header, width, height) = (word(0)? as usize, word(4)? as i32, word(8)? as i32);
    let (depth, compression) = (word(12)? >> 16, word(16)?);
    let masks = match compression {
        0 => [0xff_0000, 0xff00, 0xff],
        BITFIELDS if depth == 32 => [word(40)?, word(44)?, word(48)?],
        _ => return None,
    };
    if header < 40 || width <= 0 || height == 0 || !matches!(depth, 24 | 32) || masks != [0xff_0000, 0xff00, 0xff] {
        return None;
    }
    let palette = 4 * word(32)?.min(256) as usize;
    let behind = if compression == BITFIELDS && header == 40 {
        12
    } else {
        0
    };
    let (columns, rows) = (width as usize, height.unsigned_abs() as usize);
    if columns.checked_mul(rows)? > MOST_PIXELS {
        return None;
    }
    let bytes = depth as usize / 8;
    let stride = (columns * bytes).next_multiple_of(4);
    let pixels = dib.get(header + behind + palette..)?.get(..stride * rows)?;
    let picture = RgbaImage::from_fn(columns as u32, rows as u32, |x, y| {
        // The first row is the lowest one, unless the height is negative.
        let row = if height > 0 { rows - 1 - y as usize } else { y as usize };
        let at = row * stride + x as usize * bytes;
        image::Rgba([pixels[at + 2], pixels[at + 1], pixels[at], 0xff])
    });
    let mut png = Vec::new();
    DynamicImage::ImageRgba8(picture)
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    Some(png)
}

#[cfg(windows)]
mod windows_clipboard {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr::null_mut;

    use super::dib_to_png;

    const LARGEST: usize = 32 << 20;
    const TEXT: u32 = 13;
    const DIB: u32 = 8;
    const DROP: u32 = 15;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(memory: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(memory: *mut c_void) -> i32;
        fn GlobalSize(memory: *mut c_void) -> usize;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(drop: *mut c_void, index: u32, name: *mut u16, len: u32) -> u32;
    }

    struct Clipboard;

    impl Clipboard {
        fn open() -> Option<Clipboard> {
            // SAFETY: no window owns it, it is only read and closed when this is dropped.
            (unsafe { OpenClipboard(null_mut()) } != 0).then_some(Clipboard)
        }

        fn bytes(&self, format: u32) -> Option<Vec<u8>> {
            // SAFETY: the clipboard is open, and it keeps the memory for as long as it is.
            unsafe {
                let memory = GetClipboardData(format);
                let len = if memory.is_null() { 0 } else { GlobalSize(memory) };
                if len == 0 || len > 4 * LARGEST {
                    return None;
                }
                let start = GlobalLock(memory);
                if start.is_null() {
                    return None;
                }
                let bytes = std::slice::from_raw_parts(start.cast::<u8>(), len).to_vec();
                GlobalUnlock(memory);
                Some(bytes)
            }
        }

        fn paths(&self) -> Vec<PathBuf> {
            const LONGEST: usize = 0x8000;
            // SAFETY: the clipboard is open, and with this index the call counts the files.
            let drop = unsafe { GetClipboardData(DROP) };
            if drop.is_null() {
                return Vec::new();
            }
            // SAFETY: as above, and the buffer is as long as the call is told.
            unsafe {
                (0..DragQueryFileW(drop, u32::MAX, null_mut(), 0))
                    .map(|index| {
                        let mut name = vec![0u16; LONGEST];
                        let len = DragQueryFileW(drop, index, name.as_mut_ptr(), LONGEST as u32) as usize;
                        PathBuf::from(OsString::from_wide(&name[..len.min(LONGEST)]))
                    })
                    .collect()
            }
        }
    }

    impl Drop for Clipboard {
        fn drop(&mut self) {
            // SAFETY: `open` opened it on this thread.
            unsafe { CloseClipboard() };
        }
    }

    fn png_format() -> u32 {
        let name: Vec<u16> = "PNG\0".encode_utf16().collect();
        // SAFETY: the name ends in a zero.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    fn has(format: u32) -> bool {
        // SAFETY: the call takes any number.
        unsafe { IsClipboardFormatAvailable(format) != 0 }
    }

    /// Whether a paste is one of files or of a picture. A table or a formatted text brings a picture of itself along
    /// with the text, and is a text.
    pub fn holds_files() -> bool {
        has(DROP) || !has(TEXT) && (has(png_format()) || has(DIB))
    }

    pub fn files() -> Result<Vec<(String, Vec<u8>)>, String> {
        if !holds_files() {
            return Ok(Vec::new());
        }
        let clipboard = Clipboard::open().ok_or("the clipboard is in use")?;
        let paths = clipboard.paths();
        if paths.is_empty() {
            let png = clipboard.bytes(png_format());
            let dib = || clipboard.bytes(DIB);
            let picture = png.or_else(|| dib_to_png(&dib()?));
            return Ok(picture.into_iter().map(|png| ("image.png".to_owned(), png)).collect());
        }
        drop(clipboard);
        let total: u64 = paths
            .iter()
            .map(|path| std::fs::metadata(path).map_or(0, |file| file.len()))
            .sum();
        if total > LARGEST as u64 {
            return Err("file is too large".to_owned());
        }
        paths
            .iter()
            .filter(|path| path.is_file())
            .map(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
                Ok((name, bytes))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dib(depth: u32, height: i32, pixels: &[u8]) -> Vec<u8> {
        let mut dib = Vec::new();
        for word in [40, 1, height as u32, depth << 16 | 1, 0, 0, 0, 0, 0, 0] {
            dib.extend(word.to_le_bytes());
        }
        dib.extend(pixels);
        dib
    }

    #[test]
    fn a_screenshot_becomes_a_png_the_right_way_up() {
        let pixels = [0, 0, 255, 0, 255, 0, 0, 0];
        for (depth, height, top) in [(32, 2, [0, 0, 255]), (24, 2, [0, 0, 255]), (32, -2, [255, 0, 0])] {
            let png = dib_to_png(&dib(depth, height, &pixels)).unwrap();
            let picture = image::load_from_memory(&png).unwrap().to_rgb8();
            assert_eq!(picture.dimensions(), (1, 2));
            assert_eq!(picture.get_pixel(0, 0).0, top, "{depth} {height}");
        }
        assert!(dib_to_png(&dib(32, 2, &pixels[..7])).is_none());
        assert!(dib_to_png(&dib(8, 2, &pixels)).is_none());
        assert!(dib_to_png(&[]).is_none());
    }
}
