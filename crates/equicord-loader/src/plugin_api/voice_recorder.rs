// VoiceMessages' recorder: takes sound from the default microphone, or an audio file, and works out what Discord wants
// next to a voice message, its length and a waveform. A take is encoded as Ogg Opus. Nothing recorded is written to
// disk. The recorder and the encoding are adapted from PhoeCord's microphone.rs and voice_messages.rs, the waveform
// from Vencord's voiceMessages (all GPL-3.0-or-later).

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use opus_pure::{
    Application, MAX_PACKET_BYTES, MAX_PACKET_SAMPLES, OggOpusReader, OggOpusWriter, OpusEncoder, OpusHead, Trim,
};
use serde_json::{Value, json};

const RATE: u32 = 24_000;
const BITRATE: i32 = 32_000;
const MOST_SECONDS: usize = 10 * 60;
const MOST_SAMPLES: usize = MOST_SECONDS * RATE as usize;
const LARGEST_FILE: usize = 25 << 20;

struct Recording {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Vec<i16>>,
}

enum Job {
    Nothing,
    Recording(Recording),
    /// Tells its own result from the one of a job that was cancelled meanwhile.
    Working(u64),
    Done(Value),
}

static JOB: Mutex<Job> = Mutex::new(Job::Nothing);
static RECORDED: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(1);

fn job() -> MutexGuard<'static, Job> {
    JOB.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `voiceRecorder(op, data?)`: "start", "elapsed" in ms, "stop", "file" with base64, "result" and "cancel". After
/// "stop" and "file" the result is null until it is ready.
pub(crate) fn call(args: &Value) -> Result<Value, String> {
    match args[0].as_str().unwrap_or_default() {
        "start" => start(),
        "elapsed" => Ok(json!(RECORDED.load(Ordering::Relaxed) * 1000 / u64::from(RATE))),
        "stop" => {
            let Job::Recording(recording) = std::mem::replace(&mut *job(), Job::Nothing) else {
                return Err("nothing is being recorded".to_owned());
            };
            recording.stop.store(true, Ordering::Release);
            work(move || {
                let take = recording.thread.join().map_err(|_| "the recording failed".to_owned())?;
                if take.is_empty() {
                    return Err("the microphone gave no sound".to_owned());
                }
                let samples: Vec<f32> = take.into_iter().map(|sample| f32::from(sample) / 32768.0).collect();
                let audio = encode(&samples).map_err(|error| error.to_string())?;
                let mut described = describe(RATE, &samples);
                described["audio"] = STANDARD.encode(audio).into();
                Ok(described)
            })
        }
        "file" => {
            let data = args[1].as_str().ok_or("expected a file")?;
            if data.len() / 4 * 3 > LARGEST_FILE {
                return Err("the file is too large".to_owned());
            }
            let bytes = crate::bridge::b64_decode(data);
            work(move || decode(&bytes).map(|(rate, samples)| describe(rate, &samples)))
        }
        "result" => {
            let mut job = job();
            match &*job {
                Job::Done(_) => {
                    let Job::Done(result) = std::mem::replace(&mut *job, Job::Nothing) else {
                        unreachable!()
                    };
                    Ok(result)
                }
                Job::Working(_) => Ok(Value::Null),
                Job::Nothing | Job::Recording(_) => Err("nothing is being prepared".to_owned()),
            }
        }
        "cancel" => {
            if let Job::Recording(recording) = std::mem::replace(&mut *job(), Job::Nothing) {
                recording.stop.store(true, Ordering::Release);
            }
            Ok(Value::Null)
        }
        _ => Err("unknown recorder call".to_owned()),
    }
}

fn start() -> Result<Value, String> {
    let mut job = job();
    if let Job::Recording(_) = &*job {
        return Err("already recording".to_owned());
    }
    RECORDED.store(0, Ordering::Relaxed);
    let stop = Arc::new(AtomicBool::new(false));
    let (opened, answer) = std::sync::mpsc::channel();
    let thread = {
        let stop = stop.clone();
        std::thread::Builder::new()
            .name("equicord-microphone".to_owned())
            .spawn(move || {
                let mut take = Vec::new();
                let mut opened = Some(opened);
                let mut push = |part: &[i16]| {
                    let room = MOST_SAMPLES - take.len();
                    take.extend_from_slice(&part[..part.len().min(room)]);
                    RECORDED.store(take.len() as u64, Ordering::Relaxed);
                };
                let mut open = |result| {
                    if let Some(opened) = opened.take() {
                        let _ = opened.send(result);
                    }
                };
                if let Err(error) = microphone::record(&stop, &mut push, &mut || open(Ok(()))) {
                    open(Err(error));
                }
                take
            })
            .map_err(|error| error.to_string())?
    };
    answer
        .recv()
        .unwrap_or_else(|_| Err("the recording thread ended".to_owned()))?;
    *job = Job::Recording(Recording { stop, thread });
    Ok(Value::Bool(true))
}

fn work(run: impl FnOnce() -> Result<Value, String> + Send + 'static) -> Result<Value, String> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    *job() = Job::Working(id);
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
            .unwrap_or_else(|_| Err("the audio could not be read".to_owned()))
            .unwrap_or_else(|error| json!({ "error": error }));
        let mut job = job();
        if matches!(&*job, Job::Working(current) if *current == id) {
            *job = Job::Done(result);
        }
    });
    Ok(Value::Bool(true))
}

// Vencord's: the root mean square of at most 256 parts, louder when the whole is quiet.
fn waveform(rate: u32, samples: &[f32]) -> Vec<u8> {
    let tenths = samples.len() * 10 / rate as usize;
    let count = tenths.clamp(samples.len().clamp(1, 32), 256);
    let part = (samples.len() / count).max(1);
    let mut bins: Vec<u8> = (0..count)
        .map(|i| {
            let part = samples.get(i * part..(i + 1) * part).unwrap_or(&[]);
            let squares: f64 = part.iter().map(|sample| f64::from(*sample).powi(2)).sum();
            ((squares / part.len().max(1) as f64).sqrt() * 255.0) as u8
        })
        .collect();
    let loudest = f64::from(bins.iter().copied().max().unwrap_or(0));
    if loudest > 0.0 {
        let ratio = 1.0 + (255.0 / loudest - 1.0) * (100.0 * (loudest / 255.0).powi(3)).min(1.0);
        for bin in &mut bins {
            *bin = (f64::from(*bin) * ratio) as u8;
        }
    }
    bins
}

fn describe(rate: u32, samples: &[f32]) -> Value {
    json!({
        "waveform": STANDARD.encode(waveform(rate, samples)),
        "duration": samples.len() as f64 / f64::from(rate),
    })
}

// The encoder's delay is flushed with silence, and the last page's position cuts it off again.
fn encode(samples: &[f32]) -> Result<Vec<u8>, opus_pure::Error> {
    let frame = RATE as usize / 50;
    let ticks = (48_000 / RATE) as usize;
    let mut encoder = OpusEncoder::new(RATE as i32, 1, Application::Voip)?;
    encoder.bitrate_bps = BITRATE;
    let head = OpusHead::for_encoder(&encoder, RATE);
    let skip = usize::from(head.pre_skip);
    let frames = (samples.len() + skip.div_ceil(ticks)).div_ceil(frame);
    let end = (skip + samples.len() * ticks) as u64;
    let mut writer = OggOpusWriter::new(Vec::new(), head)?;
    let mut packet = vec![0; MAX_PACKET_BYTES];
    let mut block = vec![0.0; frame];
    for i in 0..frames {
        let from = (i * frame).min(samples.len());
        let to = (from + frame).min(samples.len());
        block[..to - from].copy_from_slice(&samples[from..to]);
        block[to - from..].fill(0.0);
        let len = encoder.encode(&block, frame, &mut packet)?;
        if i + 1 == frames {
            let left = end.saturating_sub(writer.granule().max(0) as u64);
            writer.write_packet_with_duration(&packet[..len], left as u32)?;
        } else {
            writer.write_packet(&packet[..len])?;
        }
    }
    writer.finish()
}

/// The rate and the first channel of an audio file.
fn decode(bytes: &[u8]) -> Result<(u32, Vec<f32>), String> {
    if bytes.starts_with(b"OggS") && bytes.get(28..36) == Some(b"OpusHead") {
        return decode_opus(bytes).map_err(|error| error.to_string());
    }
    #[cfg(windows)]
    return crate::plugin_api::audio_player::samples(bytes);
    #[cfg(not(windows))]
    Err("only Ogg Opus files can be read here".to_owned())
}

fn decode_opus(bytes: &[u8]) -> Result<(u32, Vec<f32>), String> {
    // About 46 minutes. A small file can hold hours of silence.
    const MOST_SAMPLES: usize = (256 << 20) / size_of::<f32>();
    let text = |error: opus_pure::Error| error.to_string();
    let mut reader = OggOpusReader::new(Cursor::new(bytes)).map_err(text)?;
    let head = reader.head().clone();
    let channels = usize::from(head.channel_count);
    let mut decoder = head.decoder(RATE as i32).map_err(text)?;
    let mut trim = Trim::new(&head, RATE as i32, channels).map_err(text)?;
    let mut block = vec![0.0; MAX_PACKET_SAMPLES * channels];
    let mut samples = Vec::new();
    while let Some(packet) = reader.read_packet().map_err(text)? {
        let len = decoder
            .decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)
            .map_err(text)?;
        if samples.len() + len > MOST_SAMPLES {
            return Err("the audio is too long".to_owned());
        }
        samples.extend(
            trim.keep(&packet, &block[..len * channels])
                .iter()
                .step_by(channels.max(1)),
        );
    }
    Ok((RATE, samples))
}

#[cfg(windows)]
mod microphone {
    use std::ffi::{CStr, c_void};
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::RATE;

    const BUFFERS: usize = 4;
    const SAMPLES: usize = RATE as usize / 10;
    const DEFAULT_DEVICE: u32 = u32::MAX;
    const CALLBACK_EVENT: u32 = 0x5_0000;
    const DONE: u32 = 1;
    const SYSTEM32: u32 = 0x800;

    // WAVEFORMATEX and WAVEHDR of mmeapi.h, which packs them.
    #[repr(C, packed)]
    struct Format {
        tag: u16,
        channels: u16,
        rate: u32,
        bytes_per_second: u32,
        block: u16,
        bits: u16,
        extra: u16,
    }

    #[repr(C, packed)]
    struct Header {
        data: *mut i16,
        len: u32,
        recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut Header,
        reserved: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *const c_void;
        fn CreateEventW(security: *const c_void, manual: i32, set: i32, name: *const u16) -> *mut c_void;
        fn WaitForSingleObject(object: *mut c_void, ms: u32) -> u32;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    type OnHeader = unsafe extern "system" fn(*mut c_void, *mut Header, u32) -> u32;
    type OnDevice = unsafe extern "system" fn(*mut c_void) -> u32;
    type Open = unsafe extern "system" fn(*mut *mut c_void, u32, *const Format, usize, usize, u32) -> u32;

    struct Winmm {
        open: Open,
        prepare: OnHeader,
        unprepare: OnHeader,
        add: OnHeader,
        start: OnDevice,
        reset: OnDevice,
        close: OnDevice,
    }

    impl Winmm {
        fn load() -> Result<Winmm, String> {
            let name: Vec<u16> = "winmm.dll\0".encode_utf16().collect();
            // SAFETY: the name ends in a zero, and the library stays loaded.
            let module = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), SYSTEM32) };
            let find = |name: &CStr| {
                if module.is_null() {
                    return Err("winmm.dll did not load".to_owned());
                }
                // SAFETY: as above.
                let found = unsafe { GetProcAddress(module, name.as_ptr().cast()) };
                (!found.is_null())
                    .then_some(found)
                    .ok_or_else(|| format!("winmm.dll has no {}", name.to_string_lossy()))
            };
            // SAFETY: the exports have the types mmeapi.h documents.
            unsafe {
                Ok(Winmm {
                    open: std::mem::transmute::<*const c_void, Open>(find(c"waveInOpen")?),
                    prepare: std::mem::transmute::<*const c_void, OnHeader>(find(c"waveInPrepareHeader")?),
                    unprepare: std::mem::transmute::<*const c_void, OnHeader>(find(c"waveInUnprepareHeader")?),
                    add: std::mem::transmute::<*const c_void, OnHeader>(find(c"waveInAddBuffer")?),
                    start: std::mem::transmute::<*const c_void, OnDevice>(find(c"waveInStart")?),
                    reset: std::mem::transmute::<*const c_void, OnDevice>(find(c"waveInReset")?),
                    close: std::mem::transmute::<*const c_void, OnDevice>(find(c"waveInClose")?),
                })
            }
        }
    }

    struct Device {
        winmm: Winmm,
        handle: *mut c_void,
        event: *mut c_void,
        // The device keeps the address of each header and buffer until it is unprepared.
        headers: Vec<*mut Header>,
        buffers: Vec<Box<[i16]>>,
    }

    fn checked(what: &str, code: u32) -> Result<(), String> {
        match code {
            0 => Ok(()),
            code => Err(format!("{what} failed with {code}")),
        }
    }

    impl Device {
        fn open() -> Result<Device, String> {
            let winmm = Winmm::load()?;
            let format = Format {
                tag: 1,
                channels: 1,
                rate: RATE,
                bytes_per_second: RATE * 2,
                block: 2,
                bits: 16,
                extra: 0,
            };
            // SAFETY: an event of our own without a name, and a device opened with it. Both are closed in Drop.
            unsafe {
                let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
                if event.is_null() {
                    return Err("no event for the microphone".to_owned());
                }
                let mut handle = std::ptr::null_mut();
                match (winmm.open)(&mut handle, DEFAULT_DEVICE, &format, event as usize, 0, CALLBACK_EVENT) {
                    0 => {}
                    code => {
                        CloseHandle(event);
                        return Err(match code {
                            2 | 6 => "no microphone was found".to_owned(),
                            code => format!("the microphone did not open ({code})"),
                        });
                    }
                }
                let mut device = Device {
                    winmm,
                    handle,
                    event,
                    headers: Vec::new(),
                    buffers: Vec::new(),
                };
                for _ in 0..BUFFERS {
                    let mut buffer = vec![0i16; SAMPLES].into_boxed_slice();
                    let header = Box::into_raw(Box::new(Header {
                        data: buffer.as_mut_ptr(),
                        len: (SAMPLES * 2) as u32,
                        recorded: 0,
                        user: 0,
                        flags: 0,
                        loops: 0,
                        next: std::ptr::null_mut(),
                        reserved: 0,
                    }));
                    device.buffers.push(buffer);
                    device.headers.push(header);
                    let size = size_of::<Header>() as u32;
                    checked("preparing the microphone", (device.winmm.prepare)(handle, header, size))?;
                    checked("preparing the microphone", (device.winmm.add)(handle, header, size))?;
                }
                checked("starting the microphone", (device.winmm.start)(handle))?;
                Ok(device)
            }
        }

        fn collect(&mut self, push: &mut dyn FnMut(&[i16]), again: bool) -> Result<(), String> {
            for &header in &self.headers {
                // SAFETY: the device sets the flag on its own thread when it is done with the header and its buffer,
                // which live as long as the device.
                unsafe {
                    let flags = &raw mut (*header).flags;
                    if flags.read_volatile() & DONE == 0 {
                        continue;
                    }
                    let len = ((*header).recorded as usize / 2).min(SAMPLES);
                    push(std::slice::from_raw_parts((*header).data, len));
                    flags.write_volatile(flags.read_volatile() & !DONE);
                    if again {
                        let size = size_of::<Header>() as u32;
                        checked("the microphone", (self.winmm.add)(self.handle, header, size))?;
                    }
                }
            }
            Ok(())
        }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            // SAFETY: the reset hands every buffer back, so the headers can be unprepared and freed before the device
            // and its event are closed.
            unsafe {
                (self.winmm.reset)(self.handle);
                for &header in &self.headers {
                    (self.winmm.unprepare)(self.handle, header, size_of::<Header>() as u32);
                    drop(Box::from_raw(header));
                }
                (self.winmm.close)(self.handle);
                CloseHandle(self.event);
            }
        }
    }

    pub(super) fn record(
        stop: &AtomicBool,
        push: &mut dyn FnMut(&[i16]),
        opened: &mut dyn FnMut(),
    ) -> Result<(), String> {
        let mut device = Device::open()?;
        opened();
        while !stop.load(Ordering::Acquire) {
            // SAFETY: the device's own event.
            unsafe { WaitForSingleObject(device.event, 50) };
            device.collect(push, true)?;
        }
        // SAFETY: the open device. The buffer it was filling comes back marked done.
        unsafe { (device.winmm.reset)(device.handle) };
        device.collect(push, false)
    }
}

// PipeWire, PulseAudio and ALSA each bring a program that writes the default microphone to its output.
#[cfg(target_os = "linux")]
mod microphone {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::RATE;

    pub(super) fn record(
        stop: &AtomicBool,
        push: &mut dyn FnMut(&[i16]),
        opened: &mut dyn FnMut(),
    ) -> Result<(), String> {
        let rate = RATE.to_string();
        let recorders: [(&str, &[&str]); 3] = [
            (
                "parec",
                &["--format=s16le", "--channels=1", "--latency-msec=100", "--rate", &rate],
            ),
            (
                "pw-record",
                &["--format", "s16", "--channels", "1", "--rate", &rate, "-"],
            ),
            ("arecord", &["-q", "-t", "raw", "-f", "S16_LE", "-c", "1", "-r", &rate]),
        ];
        let mut child = recorders
            .into_iter()
            .find_map(|(name, args)| {
                Command::new(name)
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()
            })
            .ok_or("neither parec, pw-record nor arecord is installed")?;
        opened();
        let mut output = child.stdout.take().ok_or("the recorder has no output")?;
        let mut bytes = vec![0; RATE as usize / 5];
        let mut result = Ok(());
        while !stop.load(Ordering::Acquire) {
            if let Err(error) = output.read_exact(&mut bytes) {
                result = Err(format!("the recorder ended: {error}"));
                break;
            }
            let samples: Vec<i16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&sample| i16::from_le_bytes(sample))
                .collect();
            push(&samples);
        }
        let _ = child.kill();
        let _ = child.wait();
        result
    }
}

#[cfg(target_os = "macos")]
mod microphone {
    use std::sync::atomic::AtomicBool;

    pub(super) fn record(_: &AtomicBool, _: &mut dyn FnMut(&[i16]), _: &mut dyn FnMut()) -> Result<(), String> {
        Err("recording is not supported on macOS yet".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.5)
            .collect()
    }

    #[test]
    fn an_encoded_take_reads_back_with_its_length() {
        let samples = tone(1.23);
        let ogg = encode(&samples).unwrap();
        assert_eq!(&ogg[..4], b"OggS");
        let (rate, back) = decode(&ogg).unwrap();
        assert_eq!((rate, back.len()), (RATE, samples.len()));
        let power = |samples: &[f32]| samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
        assert!((power(&back) - power(&samples)).abs() < 0.03);
    }

    #[test]
    fn a_waveform_has_a_bar_for_every_tenth_of_a_second() {
        let mut samples = tone(5.0);
        samples.extend(vec![0.0; RATE as usize]);
        let bins = waveform(RATE, &samples);
        assert_eq!(bins.len(), 60);
        assert!(bins[10] > 200 && bins[59] == 0, "{bins:?}");
        assert_eq!(waveform(RATE, &tone(60.0)).len(), 256);
        assert_eq!(waveform(RATE, &tone(0.5)).len(), 32);
        assert_eq!(waveform(RATE, &[0.0; 4]), [0; 4]);
    }

    #[test]
    fn a_file_is_described_off_the_calling_thread() {
        let _ = call(&json!(["cancel"]));
        assert!(call(&json!(["result"])).is_err());
        assert!(call(&json!(["stop"])).is_err());
        let file = STANDARD.encode(encode(&tone(2.0)).unwrap());
        call(&json!(["file", file])).unwrap();
        let result = loop {
            match call(&json!(["result"])).unwrap() {
                Value::Null => std::thread::sleep(std::time::Duration::from_millis(5)),
                result => break result,
            }
        };
        assert_eq!(result["duration"], 2.0);
        assert!(
            result["waveform"].as_str().is_some_and(|waveform| waveform.len() == 44),
            "{result}"
        );
        call(&json!(["file", "bm90IGF1ZGlv"])).unwrap();
        let failed = loop {
            match call(&json!(["result"])).unwrap() {
                Value::Null => std::thread::sleep(std::time::Duration::from_millis(5)),
                result => break result,
            }
        };
        assert!(failed["error"].is_string(), "{failed}");
    }
}
