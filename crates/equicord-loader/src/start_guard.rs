// A build that brings Phoenix down as it starts would lock the user out, and one can arrive by itself, with an update
// of either side. So each start is written down next to the library until it went well. After two processes that ended
// before that, Phoenix starts once without Okcord, and an Okcord update that did it is taken back.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::components::settings::tabs::updater;
use crate::log;

const MOST_FAILED: usize = 2;
// A start that lasts this long went well.
const SETTLED: Duration = Duration::from_secs(30);
const OPENED: Duration = Duration::from_secs(10);
const RECORD: &str = ".starts";

static RETRY: AtomicBool = AtomicBool::new(false);

/// Whether the start before this one failed. The user's own plugins sit such a start out, so one of
/// them can't be taken for a broken update or keep the settings page that removes it out of reach.
#[cfg(not(test))]
pub fn is_retry() -> bool {
    RETRY.load(Ordering::Relaxed)
}

// Ids are used again, the time a process was created tells the two apart.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Process {
    id: u32,
    created: u64,
}

fn created(id: u32) -> Option<u64> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, process: u32) -> *mut std::ffi::c_void;
        fn GetProcessTimes(
            process: *mut std::ffi::c_void,
            created: *mut u64,
            times: *mut u64,
            _: *mut u64,
            _: *mut u64,
        ) -> i32;
        fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
    }
    const QUERY_LIMITED: u32 = 0x1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_TIMEOUT: u32 = 258;
    let mut times = [0u64; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: a valid handle has no other owner, and the times are as large as a FILETIME.
    let runs = unsafe {
        let handle = OpenProcess(QUERY_LIMITED | SYNCHRONIZE, 0, id);
        if handle.is_null() {
            return None;
        }
        let handle = OwnedHandle::from_raw_handle(handle);
        GetProcessTimes(handle.as_raw_handle(), created, exited, kernel, user) != 0
            && WaitForSingleObject(handle.as_raw_handle(), 0) == WAIT_TIMEOUT
    };
    runs.then_some(times[0])
}

fn runs(process: &Process) -> bool {
    created(process.id) == Some(process.created)
}

fn this() -> Process {
    let id = std::process::id();
    Process {
        id,
        created: created(id).unwrap_or_default(),
    }
}

fn record() -> Option<PathBuf> {
    let mut record = updater::module().ok()?.into_os_string();
    record.push(RECORD);
    Some(record.into())
}

fn read(record: &Path) -> Vec<Process> {
    let text = std::fs::read_to_string(record).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let (id, created) = line.split_once(' ')?;
            Some(Process {
                id: id.parse().ok()?,
                created: created.parse().ok()?,
            })
        })
        .collect()
}

// Without a record nothing is counted, and no start is refused.
fn write(record: &Path, starts: &[Process]) {
    let _ = match starts {
        [] => std::fs::remove_file(record),
        _ => {
            let lines: Vec<String> = starts
                .iter()
                .map(|start| format!("{} {}", start.id, start.created))
                .collect();
            std::fs::write(record, lines.join("\n"))
        }
    };
}

// Whether `this` may attach.
fn admit(record: &Path, this: Process, runs: impl Fn(&Process) -> bool) -> bool {
    let (mut starts, mut failed): (Vec<Process>, Vec<Process>) = read(record).into_iter().partition(runs);
    let refused = failed.len() >= MOST_FAILED;
    RETRY.store(!failed.is_empty(), Ordering::Relaxed);
    if refused {
        // The next start tries again, and one more failure is enough to refuse the one after it.
        failed.truncate(MOST_FAILED - 1);
    } else {
        starts.push(this);
    }
    starts.extend(failed);
    write(record, &starts);
    !refused
}

// An orderly end clears the failures before it too, unless another Phoenix runs: that one was only handed something.
fn leave(record: &Path, this: Process, runs: impl Fn(&Process) -> bool) {
    let mut starts = read(record);
    starts.retain(|start| *start != this);
    if !starts.iter().any(runs) {
        starts.clear();
    }
    write(record, &starts);
}

pub fn ends_orderly() {
    if let Some(record) = record() {
        leave(&record, this(), runs);
    }
}

pub fn begin() -> bool {
    let Some(record) = record() else { return true };
    if admit(&record, this(), runs) {
        std::thread::spawn(move || {
            std::thread::sleep(SETTLED);
            write(&record, &[]);
            updater::forget_previous();
        });
        return true;
    }
    let taken_back = updater::take_back();
    if taken_back.is_some() {
        write(&record, &[]);
    }
    std::thread::spawn(move || {
        let what = match taken_back {
            Some(version) => format!(
                "Discord closed twice in a row while Okcord {version} was starting. This time Discord runs without Okcord, the next start uses the version before it."
            ),
            None => "Discord closed twice in a row while Okcord was starting. This time Discord runs without Okcord, the next start tries it again. If that fails too, look for a new version at https://github.com/Kefisto/okcord/releases or run uninstall.bat.".to_owned(),
        };
        log(&format!("start guard: {what}"));
        // Before that, Phoenix opens its window over the message.
        std::thread::sleep(OPENED);
        tell(&what);
    });
    false
}

#[cfg(test)]
fn tell(_: &str) {}

#[cfg(not(test))]
fn tell(what: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(owner: *mut std::ffi::c_void, text: *const u16, title: *const u16, kind: u32) -> i32;
    }
    const WARNING: u32 = 0x30;
    const FOREGROUND: u32 = 0x1_0000;
    const TOPMOST: u32 = 0x4_0000;
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(what), wide("Okcord"));
    // SAFETY: both texts end in a null and outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            WARNING | FOREGROUND | TOPMOST,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(id: u32) -> Process {
        Process { id, created: 7 }
    }

    fn with_record(name: &str, test: impl FnOnce(&Path)) {
        let dir = std::env::temp_dir().join(format!("okcord-start-guard-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        test(&dir.join("version.dll.starts"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn after_two_failed_starts_every_other_start_is_without_the_loader() {
        with_record("failed", |record| {
            let starts: Vec<bool> = (0..7).map(|id| admit(record, process(id), |_| false)).collect();
            assert_eq!(starts, [true, true, false, true, false, true, false]);
            std::fs::write(record, "no process\n1").unwrap();
            assert!(admit(record, process(1), |_| false));
        });
    }

    #[test]
    fn starts_that_still_run_are_no_failures() {
        with_record("running", |record| {
            assert!((0..5).all(|id| admit(record, process(id), |_| true)));
            assert_eq!(read(record).len(), 5);
        });
    }

    #[test]
    fn an_orderly_end_clears_the_failures_only_when_no_other_phoenix_runs() {
        with_record("orderly", |record| {
            for id in 1..=3 {
                write(record, &[process(1), process(2), process(3)]);
                leave(record, process(3), |start| start.id == id);
                assert_eq!(read(record).len(), if id == 3 { 0 } else { 2 });
            }
            assert!(!record.exists() || !read(record).is_empty());
        });
    }

    #[test]
    fn a_process_runs_until_it_ends_and_an_id_alone_is_not_enough() {
        let this = this();
        assert!(this.created != 0 && runs(&this));
        assert!(!runs(&Process { created: 1, ..this }));
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "pause"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let id = child.id();
        let child_process = Process {
            id,
            created: created(id).unwrap(),
        };
        assert!(runs(&child_process));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!runs(&child_process));
    }
}
