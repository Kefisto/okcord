// Reads the .tar.gz GitHub packs a repository into.

use crate::api::rest;

type Result<T> = std::result::Result<T, String>;

const LIMIT: usize = 512 << 20;
const BLOCK: usize = 512;

/// A file of the archive, by its path without the folder everything is in.
pub(super) type Packed = Vec<(String, Vec<u8>)>;

pub(super) fn fetch(url: &str) -> Result<rest::Response> {
    let (sender, answer) = std::sync::mpsc::channel();
    rest::download_repository(url, move |response| {
        let _ = sender.send(response);
    });
    let response = answer.recv().map_err(|_| "the download was given up")??;
    match response.status {
        200 => Ok(response),
        404 => Err("there is nothing at this link, or it is private".to_owned()),
        status => Err(format!("the server answered with status {status}")),
    }
}

fn inflate(bytes: &[u8]) -> Result<Vec<u8>> {
    const HEADER_CRC: u8 = 2;
    const EXTRA: u8 = 4;
    const NAME: u8 = 8;
    const COMMENT: u8 = 16;
    let broken = || "the download is not a repository archive".to_owned();
    let Some((&[0x1f, 0x8b, 8, flags, ..], mut rest)) = bytes.split_at_checked(10) else {
        return Err(broken());
    };
    if flags & EXTRA != 0 {
        let (size, after) = rest.split_first_chunk::<2>().ok_or_else(broken)?;
        rest = after.get(usize::from(u16::from_le_bytes(*size))..).ok_or_else(broken)?;
    }
    for text in [NAME, COMMENT] {
        if flags & text != 0 {
            let end = rest.iter().position(|&byte| byte == 0).ok_or_else(broken)?;
            rest = &rest[end + 1..];
        }
    }
    if flags & HEADER_CRC != 0 {
        rest = rest.get(2..).ok_or_else(broken)?;
    }
    miniz_oxide::inflate::decompress_to_vec_with_limit(rest, LIMIT).map_err(|_| broken())
}

fn text(field: &[u8]) -> String {
    let end = field.iter().position(|&byte| byte == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).trim().to_owned()
}

// The path of a pax header: "<length> path=<value>\n".
fn long_path(records: &[u8]) -> Option<String> {
    let mut rest = records;
    while let Some(space) = rest.iter().position(|&byte| byte == b' ') {
        let length: usize = std::str::from_utf8(&rest[..space]).ok()?.parse().ok()?;
        let record = rest.get(space + 1..length)?;
        if let Some(path) = record.strip_prefix(b"path=") {
            return String::from_utf8(path.trim_ascii_end().to_vec()).ok();
        }
        rest = &rest[length..];
    }
    None
}

/// The files of the archive `keep` wants.
pub(super) fn unpack(bytes: &[u8], keep: impl Fn(&str) -> bool) -> Result<Packed> {
    let archive = inflate(bytes)?;
    let mut files = Packed::new();
    let mut long = None;
    let mut at = 0;
    while let Some(header) = archive.get(at..at + BLOCK).filter(|header| header[0] != 0) {
        let size = usize::from_str_radix(&text(&header[124..136]), 8).map_err(|_| "the archive is broken")?;
        let start = at + BLOCK;
        let data = start
            .checked_add(size)
            .and_then(|end| archive.get(start..end))
            .ok_or("the archive is cut off")?;
        at = start + size.next_multiple_of(BLOCK);
        match header[156] {
            b'x' => long = long_path(data),
            b'0' | 0 => {
                let name = long.take().unwrap_or_else(|| {
                    let name = text(&header[..100]);
                    match text(&header[345..500]) {
                        prefix if prefix.is_empty() => name,
                        prefix => format!("{prefix}/{name}"),
                    }
                });
                if let Some((_, path)) = name.split_once('/')
                    && keep(path)
                {
                    files.push((path.to_owned(), data.to_vec()));
                }
            }
            b'g' => {}
            _ => long = None,
        }
    }
    Ok(files)
}
