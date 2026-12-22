// The voices `speak` can pick, read from where Windows keeps its desktop speech voices.

use std::ffi::c_void;

use serde_json::{Value, json};

const LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
const TOKENS: &str = r"SOFTWARE\Microsoft\Speech\Voices\Tokens";
const STRING: u32 = 0x2;
const MOST_VOICES: u32 = 256;
const NAME_LENGTH: usize = 260;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegEnumKeyW(key: isize, index: u32, name: *mut u16, length: u32) -> i32;
    fn RegOpenKeyW(key: isize, path: *const u16, opened: *mut isize) -> i32;
    fn RegCloseKey(key: isize) -> i32;
    fn RegGetValueW(
        key: isize,
        path: *const u16,
        name: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LCIDToLocaleName(locale: u32, name: *mut u16, length: i32, flags: u32) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

fn attribute(tokens: isize, voice: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; NAME_LENGTH];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: the buffer is as large as `size` says, and the strings end in a zero.
    let status = unsafe {
        RegGetValueW(
            tokens,
            wide(&format!(r"{voice}\Attributes")).as_ptr(),
            wide(name).as_ptr(),
            STRING,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (status == 0).then(|| text(&buffer)).filter(|value| !value.is_empty())
}

// A voice names its languages as hexadecimal ids, "409;9".
fn language(ids: &str) -> Option<String> {
    let id = u32::from_str_radix(ids.split(';').next()?.trim(), 16).ok()?;
    let mut name = [0u16; 85];
    // SAFETY: the buffer is as long as the call is told.
    let length = unsafe { LCIDToLocaleName(id, name.as_mut_ptr(), name.len() as i32, 0) };
    (length > 0).then(|| text(&name))
}

pub fn installed(_: &Value) -> Result<Value, String> {
    let mut tokens = 0;
    // SAFETY: the opened key is closed below.
    if unsafe { RegOpenKeyW(LOCAL_MACHINE, wide(TOKENS).as_ptr(), &mut tokens) } != 0 {
        return Ok(json!([]));
    }
    let mut voices = Vec::new();
    for index in 0..MOST_VOICES {
        let mut name = [0u16; NAME_LENGTH];
        // SAFETY: the buffer is as long as the call is told, and `tokens` is open.
        if unsafe { RegEnumKeyW(tokens, index, name.as_mut_ptr(), name.len() as u32) } != 0 {
            break;
        }
        let token = text(&name);
        if let Some(name) = attribute(tokens, &token, "Name") {
            let language = attribute(tokens, &token, "Language").and_then(|ids| language(&ids));
            voices.push(json!({ "name": name, "language": language.unwrap_or_default() }));
        }
    }
    // SAFETY: opened above.
    unsafe { RegCloseKey(tokens) };
    Ok(Value::Array(voices))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_voice_language_is_read_from_its_first_id() {
        assert_eq!(super::language("409;9").as_deref(), Some("en-US"));
        assert_eq!(super::language("407").as_deref(), Some("de-DE"));
        assert_eq!(super::language("english"), None);
    }

    #[test]
    fn the_voices_are_a_list_without_any_installed() {
        assert!(super::installed(&serde_json::Value::Null).unwrap().is_array());
    }
}
