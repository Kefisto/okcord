use std::borrow::Cow;
#[cfg(windows)]
use std::ffi::c_void;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::REPO_URL;
use crate::api::{rest, settings_model};
use crate::components::gpui::interned;
use crate::components::gpui::{Div, Gpui, SharedString};
use crate::log;
use crate::patches::relaunch;
use crate::plugin_api::notifications;

const REPO: &str = "Kefisto/okcord";
const HASH: &str = env!("EQUICORD_GIT_HASH");
const VERSION: &str = env!("CARGO_PKG_VERSION");
// Only Windows builds are published.
const HAS_RELEASES: bool = cfg!(windows);
const FIRST_CHECK: Duration = Duration::from_secs(60);
// Discord stays open for days in the tray.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const BUILD_URL: &str = concat!("https://github.com/Kefisto/okcord/commit/", env!("EQUICORD_GIT_HASH"));
const SOURCE: &str = env!("EQUICORD_SOURCE_DIR");
#[cfg(windows)]
const ASSET: &str = "okcord.dll.zlib";
#[cfg(target_os = "macos")]
const ASSET: &str = "libokcord.dylib.zlib";
#[cfg(target_os = "linux")]
const ASSET: &str = "libokcord.so.zlib";
#[cfg(windows)]
const LIBRARY: &str = "okcord.dll";
#[cfg(target_os = "macos")]
const LIBRARY: &str = "libokcord.dylib";
#[cfg(target_os = "linux")]
const LIBRARY: &str = "libokcord.so";
const LIBRARY_LIMIT: usize = 256 << 20;
#[cfg(windows)]
const MAGIC: &[u8] = b"MZ";
#[cfg(target_os = "linux")]
const MAGIC: &[u8] = b"\x7fELF";
const SURFACE: [f32; 4] = [0.65, 0.08, 0.52, 0.05];
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const LINK: [f32; 4] = [0.6, 0.85, 0.62, 1.0];
const RED: [f32; 4] = [0.0, 0.8, 0.65, 1.0];

// Mana button variants and size.
const PRIMARY: u8 = 0;
const SECONDARY: u8 = 1;
const SMALL: u8 = 1;

#[derive(Clone)]
struct Commit {
    short: String,
    url: String,
    by: String,
    message: String,
}

type Commits = Vec<Commit>;

// The library in a release, compressed. GitHub makes the checksum of what was uploaded.
#[derive(Clone, Debug, PartialEq)]
struct Download {
    version: String,
    url: String,
    size: usize,
    sha256: String,
}

#[derive(Clone)]
enum State {
    Idle,
    Checking,
    UpToDate,
    Newer(Commits),
    // Dev builds have no download, they rebuild instead.
    Outdated(String, Commits, Option<Download>),
    Updating(&'static str),
    Updated,
    Failed(Cow<'static, str>),
}

const OLD: &str = ".old-";
const BAD: &str = ".bad";
// The version that was taken back is not installed again by itself.
const REFUSED: &str = ".refused";

static STATE: Mutex<State> = Mutex::new(State::Idle);
static AUTO: AtomicBool = AtomicBool::new(false);
// The version the user was last told about, so the repeated check tells it once.
static TOLD: Mutex<Option<Option<String>>> = Mutex::new(None);

/// Whether the last check found a newer version that is not installed yet.
pub(crate) fn is_outdated() -> bool {
    matches!(
        *STATE.lock().unwrap_or_else(|err| err.into_inner()),
        State::Outdated(..) | State::Updating(_)
    )
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleExW(flags: u32, address: *const c_void, module: *mut *mut c_void) -> i32;
    fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[repr(C)]
struct DlInfo {
    file: *const core::ffi::c_char,
    base: *mut core::ffi::c_void,
    symbol: *const core::ffi::c_char,
    address: *mut core::ffi::c_void,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[link(name = "dl")]
unsafe extern "C" {
    fn dladdr(address: *const core::ffi::c_void, info: *mut DlInfo) -> i32;
}

fn set(state: State) {
    let notify = match state {
        State::Updated | State::Failed(_) => AUTO.swap(false, Ordering::Relaxed) && matches!(state, State::Updated),
        _ => false,
    };
    *STATE.lock().unwrap_or_else(|err| err.into_inner()) = state;
    if notify && settings_model::get("autoUpdateNotification") {
        notifications::show("Okcord has been updated! Restart Discord to use the new version.");
    }
}

#[cfg(windows)]
pub(crate) fn module() -> Result<PathBuf, &'static str> {
    use std::os::windows::ffi::OsStringExt;
    const FROM_ADDRESS: u32 = 0x4;
    const UNCHANGED_REFCOUNT: u32 = 0x2;
    let mut handle = std::ptr::null_mut();
    let mut name = [0u16; 1024];
    // SAFETY: the address is in this module, and the name buffer outlives the call.
    let len = unsafe {
        match GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, module as *const c_void, &mut handle) {
            0 => 0,
            _ => GetModuleFileNameW(handle, name.as_mut_ptr(), name.len() as u32) as usize,
        }
    };
    match len {
        1..1024 => Ok(PathBuf::from(OsString::from_wide(&name[..len]))),
        _ => Err("Could not find the loaded okcord.dll."),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn module() -> Result<PathBuf, &'static str> {
    use std::os::unix::ffi::OsStringExt;
    let mut info = DlInfo {
        file: std::ptr::null(),
        base: std::ptr::null_mut(),
        symbol: std::ptr::null(),
        address: std::ptr::null_mut(),
    };
    // SAFETY: the address is in this library, and its name stays valid while the library is loaded.
    let file = unsafe {
        match dladdr(module as *const core::ffi::c_void, &mut info) {
            0 => None,
            _ if info.file.is_null() => None,
            _ => Some(core::ffi::CStr::from_ptr(info.file).to_bytes().to_vec()),
        }
    };
    file.map(|file| PathBuf::from(OsString::from_vec(file)))
        .filter(|path| path.is_absolute())
        .ok_or(if cfg!(target_os = "macos") {
            "Could not find the loaded libokcord.dylib."
        } else {
            "Could not find the loaded libokcord.so."
        })
}

fn aside(path: &Path) -> std::io::Result<PathBuf> {
    let mut moved = path.as_os_str().to_owned();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    moved.push(format!("{OLD}{stamp}"));
    fs::rename(path, &moved).map(|()| PathBuf::from(moved))
}

fn beside(live: &Path, mark: &str) -> Vec<PathBuf> {
    let prefix = format!("{}{mark}", live.file_name().unwrap_or_default().to_string_lossy());
    let entries = live.parent().and_then(|dir| fs::read_dir(dir).ok());
    let mut found: Vec<PathBuf> = entries
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

// The versions an update moved aside are kept until the new one has started well.
pub fn forget_previous() {
    let Ok(live) = module() else { return };
    for left in beside(&live, OLD).into_iter().chain(beside(&live, BAD)) {
        let _ = fs::remove_file(left);
    }
}

// Puts back the version before the update and names the one it took away. The loaded file stays where it is on disk
// under another name, so this only counts from the next start on.
#[cfg(windows)]
pub fn take_back() -> Option<&'static str> {
    restore(&module().ok()?).then(|| {
        let _ = fs::write(refused_record(), VERSION);
        VERSION
    })
}

#[cfg(any(windows, test))]
fn restore(live: &Path) -> bool {
    let Some(previous) = beside(live, OLD).pop() else {
        return false;
    };
    let mut bad = live.as_os_str().to_owned();
    bad.push(BAD);
    if fs::rename(live, &bad).is_err() {
        return false;
    }
    fs::rename(&previous, live)
        .inspect_err(|_| {
            let _ = fs::rename(&bad, live);
        })
        .is_ok()
}

fn refused_record() -> PathBuf {
    beside_module(REFUSED)
}

fn beside_module(mark: &str) -> PathBuf {
    let mut path = module().unwrap_or_default().into_os_string();
    path.push(mark);
    path.into()
}

// What a new folder of Phoenix needs besides the library, so an update that never ran in the old one can still be
// taken back there.
#[cfg(windows)]
pub fn carry_over(live: &Path, to: &Path) -> std::io::Result<()> {
    for mark in [OLD, REFUSED] {
        let Some(from) = beside(live, mark).pop() else { continue };
        let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let kept = name.rsplit_once(mark).map_or("", |(_, rest)| rest);
        fs::copy(&from, to.join(format!("version.dll{mark}{kept}")))?;
    }
    Ok(())
}

// Every library says its version, so one that was released under another is not installed again and again.
// Exported, or the linker drops it.
#[unsafe(no_mangle)]
pub static OKCORD_VERSION_MARK: &str = concat!("okcord-version:", env!("CARGO_PKG_VERSION"), ";");

fn says_version(library: &[u8], version: &str) -> bool {
    let mark = format!("okcord-version:{version};");
    library.windows(mark.len()).any(|part| part == mark.as_bytes())
}

// try-once.bat brings its own library along, a Phoenix that starts without it has no Okcord.
fn is_installed() -> bool {
    !cfg!(windows)
        || module().is_ok_and(|live| {
            live.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("version.dll"))
        })
}

fn is_refused(version: &str) -> bool {
    fs::read_to_string(refused_record()).is_ok_and(|refused| refused.trim() == version)
}

fn parts(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

fn is_newer(version: &str, than: &str) -> bool {
    parts(version)
        .zip(parts(than))
        .is_some_and(|(version, than)| version > than)
}

fn download_in(release: &Value, version: &str) -> Option<Download> {
    let asset = release["assets"]
        .as_array()?
        .iter()
        .find(|asset| asset["name"] == ASSET)?;
    Some(Download {
        version: version.to_owned(),
        url: asset["browser_download_url"].as_str()?.to_owned(),
        size: asset["size"].as_u64()? as usize,
        sha256: asset["digest"].as_str()?.strip_prefix("sha256:")?.to_owned(),
    })
}

fn unpack(bytes: &[u8], download: &Download) -> Result<Vec<u8>, &'static str> {
    let sum: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    if bytes.len() != download.size || !sum.eq_ignore_ascii_case(&download.sha256) {
        return Err("The download does not match its checksum.");
    }
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, LIBRARY_LIMIT)
        .ok()
        .filter(|library| is_valid_binary(library) && says_version(library, &download.version))
        .ok_or("The download is not a library of that version.")
}

// A loaded module can be renamed but not overwritten.
fn replace(live: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut staged = live.as_os_str().to_owned();
    staged.push(".new");
    // The renames can reach the disk before the bytes do, and a library cut short by a power loss keeps Phoenix from
    // starting at all.
    fs::File::create(&staged)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .inspect_err(|_| {
            let _ = fs::remove_file(&staged);
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    }
    let moved = aside(live).ok();
    fs::rename(&staged, live).inspect_err(|_| {
        let _ = fs::remove_file(&staged);
        if let Some(moved) = &moved {
            let _ = fs::rename(moved, live);
        }
    })
}

fn run(dir: &Path, argv: &[&str]) -> Result<String, Cow<'static, str>> {
    let name = argv
        .iter()
        .filter(|arg| !matches!(**arg, "cmd" | "/C"))
        .take(2)
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let mut command = Command::new(argv[0]);
    command
        .args(&argv[1..])
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("LD_PRELOAD")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let output = command.output().map_err(|err| format!("Could not run {name}: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    log(&format!("updater: {name} failed\n{stderr}{stdout}"));
    let reason = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("no output");
    Err(format!("{name} failed: {reason}").into())
}

fn failure(result: Result<rest::Response, String>) -> State {
    State::Failed(match result {
        Ok(response) => format!("GitHub returned status {}.", response.status).into(),
        Err(err) => {
            log(&format!("updater: {err}"));
            format!("Could not reach GitHub: {err}").into()
        }
    })
}

fn outdated(commits: Commits, download: Option<Download>) -> State {
    let text = match (&download, commits.len()) {
        (Some(download), _) => format!("Okcord {} is available.", download.version),
        (None, 1) => "There is 1 update available.".to_owned(),
        (None, count) => format!("There are {count} updates available."),
    };
    State::Outdated(text, commits, download)
}

fn finish(state: State) {
    let version = match &state {
        State::Outdated(_, _, download) => Some(download.as_ref().map(|download| download.version.clone())),
        _ => None,
    };
    if let State::Failed(why) = &state {
        log(&format!("updater: {why}"));
    }
    set(state);
    let (Some(version), true) = (version, AUTO.load(Ordering::Relaxed)) else {
        return AUTO.store(false, Ordering::Relaxed);
    };
    if version.as_deref().is_some_and(is_refused) {
        log("updater: the newest version was taken back after failed starts, it is not installed by itself");
        return AUTO.store(false, Ordering::Relaxed);
    }
    if settings_model::get("autoUpdate") && is_installed() && !cfg!(feature = "dev") {
        return update();
    }
    AUTO.store(false, Ordering::Relaxed);
    let mut told = TOLD.lock().unwrap_or_else(|err| err.into_inner());
    if told.as_ref() != Some(&version) {
        *told = Some(version);
        notifications::show("A new version of Okcord is available!");
    }
}

// An installed update waits for its restart, a check then would compare the
// build that still runs and offer the same update again.
fn may_check(state: &State) -> bool {
    match state {
        State::Checking | State::Updating(_) | State::Updated => false,
        State::Idle | State::UpToDate | State::Newer(_) | State::Outdated(..) | State::Failed(_) => true,
    }
}

fn check() {
    let mut state = STATE.lock().unwrap_or_else(|err| err.into_inner());
    if !may_check(&state) {
        return;
    }
    *state = State::Checking;
    drop(state);
    if cfg!(feature = "dev") {
        std::thread::spawn(|| {
            let root = Path::new(SOURCE);
            let commits = |range: &str| {
                run(root, &["git", "log", range, "--pretty=format:%H%x00%an%x00%s"]).map(|out| {
                    out.lines()
                        .filter_map(|line| {
                            let mut fields = line.splitn(3, '\0');
                            let (sha, author, message) = (fields.next()?, fields.next()?, fields.next()?);
                            let short = sha.get(..7).unwrap_or(sha);
                            Some(Commit {
                                short: short.to_owned(),
                                url: format!("https://github.com/{REPO}/commit/{sha}"),
                                by: format!("by {author}"),
                                message: message.to_owned(),
                            })
                        })
                        .collect::<Commits>()
                })
            };
            let found = run(root, &["git", "fetch"]).and_then(|_| Ok((commits("@{u}..HEAD")?, commits("HEAD..@{u}")?)));
            finish(match found {
                Ok((newer, _)) if !newer.is_empty() => State::Newer(newer),
                Ok((_, behind)) if behind.is_empty() => State::UpToDate,
                Ok((_, behind)) => outdated(behind, None),
                Err(err) => State::Failed(err),
            });
        });
        return;
    }
    if !HAS_RELEASES {
        return finish(State::Failed("This build has no releases to update from yet.".into()));
    }
    let get = |path: String| {
        serde_json::json!({
            "method": "GET",
            "path": path,
            "headers": {
                "Accept": "application/vnd.github+json",
                "User-Agent": "Okcord/2.0",
            },
        })
    };
    let latest = get(format!("https://api.github.com/repos/{REPO}/releases/latest"));
    rest::public_get(latest, move |result| {
        let release: Value = match result {
            Ok(response) if response.status == 200 => match serde_json::from_str(&response.text) {
                Ok(val) => val,
                Err(_) => return finish(State::Failed("GitHub returned unreadable release data.".into())),
            },
            Ok(response) if response.status == 404 => {
                return finish(State::Failed("No release found on GitHub.".into()));
            }
            other => return finish(failure(other)),
        };
        let tag = release["tag_name"].as_str().unwrap_or_default();
        let version = tag.strip_prefix('v').unwrap_or(tag);
        if parts(version).is_none() {
            return finish(State::Failed("The latest release has no version.".into()));
        }
        if !is_newer(version, VERSION) {
            return finish(State::UpToDate);
        }
        let Some(download) = download_in(&release, version) else {
            return finish(State::Failed(format!("The latest release has no {ASSET}.").into()));
        };
        // The list of commits is only there to read, the update does without it.
        let compare = get(format!("https://api.github.com/repos/{REPO}/compare/{HASH}...{tag}"));
        rest::public_get(compare, move |result| {
            let commits = result
                .ok()
                .filter(|response| response.status == 200)
                .and_then(|response| serde_json::from_str::<Value>(&response.text).ok())
                .map(|json| commits_in(&json))
                .unwrap_or_default();
            finish(outdated(commits, Some(download)));
        });
    });
}

fn commits_in(comparison: &Value) -> Commits {
    let commits = comparison["commits"].as_array().into_iter().flatten().rev();
    commits
        .map(|commit| {
            let message = commit["commit"]["message"].as_str().unwrap_or_default();
            let sha = commit["sha"].as_str().unwrap_or_default();
            let author = commit["author"]["login"]
                .as_str()
                .or(commit["commit"]["author"]["name"].as_str())
                .unwrap_or("Unknown");
            Commit {
                short: sha.get(..7).unwrap_or(sha).to_owned(),
                url: format!("https://github.com/{REPO}/commit/{sha}"),
                by: format!("by {author}"),
                message: message.lines().next().unwrap_or_default().to_owned(),
            }
        })
        .collect()
}

fn is_valid_binary(bytes: &[u8]) -> bool {
    #[cfg(target_os = "macos")]
    {
        bytes.starts_with(b"\xcf\xfa\xed\xfe")
            || bytes.starts_with(b"\xca\xfe\xba\xbe")
            || bytes.starts_with(b"\xbe\xba\xfe\xca")
    }
    #[cfg(not(target_os = "macos"))]
    {
        bytes.starts_with(MAGIC)
    }
}

fn download_update(download: Download) {
    rest::download_update(&download.url.clone(), move |result| {
        let response = match result {
            Ok(response) if response.status == 200 => response,
            other => return finish(failure(other)),
        };
        let installed = unpack(&response.bytes, &download)
            .map_err(Cow::from)
            .and_then(|library| Ok((module().map_err(Cow::from)?, library)))
            .and_then(|(live, library)| {
                replace(&live, &library).map_err(|err| format!("Could not install the update: {err}").into())
            });
        finish(match installed {
            Ok(()) => {
                log(&format!(
                    "updater: installed {}, it runs from the next start on",
                    download.version
                ));
                State::Updated
            }
            Err(err) => State::Failed(err),
        });
    });
}

fn update() {
    let mut state = STATE.lock().unwrap_or_else(|err| err.into_inner());
    let State::Outdated(_, _, download) = &*state else {
        return;
    };
    let download = download.clone();
    *state = State::Updating("Updating...");
    drop(state);
    let Some(download) = download else {
        std::thread::spawn(rebuild);
        return;
    };
    download_update(download);
}

fn rebuild() {
    let root = Path::new(SOURCE);
    let plugins = root.join("plugins");
    let output = root.join("target").join("release").join(LIBRARY);
    let live = match module() {
        Ok(live) => live,
        Err(err) => return set(State::Failed(err.into())),
    };
    // Loaded straight from the build output. Windows locks it, and cargo hard-links it to deps.
    let moved: Vec<(PathBuf, PathBuf)> = match fs::canonicalize(&live).ok() == fs::canonicalize(&output).ok() {
        true => [
            output.clone(),
            root.join("target").join("release").join("deps").join(LIBRARY),
        ]
        .into_iter()
        .filter_map(|path| Some((aside(&path).ok()?, path)))
        .collect(),
        false => Vec::new(),
    };
    let pnpm: &[&str] = if cfg!(windows) {
        &["cmd", "/C", "pnpm"]
    } else {
        &["pnpm"]
    };
    let steps = [
        ("Pulling...", root, vec!["git", "pull"]),
        (
            "Installing dependencies...",
            plugins.as_path(),
            [pnpm, &["install"]].concat(),
        ),
        (
            "Bundling plugins...",
            plugins.as_path(),
            [pnpm, &["run", "bundle"]].concat(),
        ),
        (
            "Building...",
            root,
            vec![
                "cargo",
                "build",
                "--release",
                "-p",
                "equicord-loader",
                "--features",
                "dev",
            ],
        ),
    ];
    let built = steps.iter().try_for_each(|(status, dir, argv)| {
        set(State::Updating(status));
        run(dir, argv).map(drop)
    });
    let installed = built.and_then(|()| match moved.is_empty() {
        true => fs::read(&output)
            .and_then(|bytes| replace(&live, &bytes))
            .map_err(|err| format!("Could not install the build: {err}").into()),
        false => Ok(()),
    });
    if installed.is_err() {
        for (moved, path) in &moved {
            if !path.exists() {
                let _ = fs::rename(moved, path);
            }
        }
    }
    set(match installed {
        Ok(()) => State::Updated,
        Err(err) => State::Failed(err),
    });
}

fn check_by_itself() {
    // A check of the user's that is under way keeps its own answer.
    if !may_check(&STATE.lock().unwrap_or_else(|err| err.into_inner())) {
        return;
    }
    AUTO.store(true, Ordering::Relaxed);
    check();
}

pub fn start() {
    // Elsewhere the start guard removes them.
    #[cfg(not(windows))]
    forget_previous();
    if cfg!(feature = "dev") {
        if settings_model::get("autoUpdate") {
            check_by_itself();
        }
        return;
    }
    if !HAS_RELEASES {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(FIRST_CHECK);
        loop {
            check_by_itself();
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

pub fn render(g: &Gpui) -> Div {
    if matches!(*STATE.lock().unwrap_or_else(|err| err.into_inner()), State::Idle) {
        check();
    }
    let page = g.child(
        g.stack(16.0),
        g.heading(
            SharedString::new("Update Preferences"),
            SharedString::new("Control how Okcord keeps itself up to date. You can choose to update automatically in the background or be notified when new updates are available."),
        ),
    );
    let page = g.child(
        page,
        g.switch_row(
            "autoUpdate",
            "Automatically update",
            if cfg!(feature = "dev") {
                "When enabled, Okcord checks for new commits when Discord starts. Dev builds are never rebuilt automatically."
            } else {
                "When enabled, Okcord will automatically download and install updates in the background without asking for confirmation. You'll need to restart Discord to apply the changes."
            },
            settings_model::get("autoUpdate"),
            settings_model::set,
        ),
    );
    let page = g.child(
        page,
        g.switch_with(
            "autoUpdateNotification",
            "Get notified when an automatic update completes",
            "Receive a notification when Okcord finishes downloading an update in the background, so you know when to restart Discord.",
            settings_model::get("autoUpdateNotification"),
            !settings_model::get("autoUpdate"),
            settings_model::set,
        ),
    );
    let (hash, commit) = match HASH {
        "" => (
            format!("(v{})", env!("CARGO_PKG_VERSION")),
            interned(&format!("commit\x1f{REPO_URL}")).ok(),
        ),
        hash => (format!("({})", hash.get(..7).unwrap_or(hash)), Some(BUILD_URL)),
    };
    let source = match cfg!(feature = "dev") {
        true => (SOURCE, None),
        false => (REPO, Some(REPO_URL)),
    };
    let page = g.child(page, g.divider());
    let page = g.child(
        page,
        g.heading(
            SharedString::new("Repository"),
            SharedString::new(if cfg!(feature = "dev") {
                "This is the source checkout Okcord rebuilds from."
            } else {
                "This is the GitHub repository where Okcord fetches updates from."
            }),
        ),
    );
    let open_url = |arg: &'static str| {
        let url = arg.split_once('\x1f').map_or(arg, |(_, url)| url);
        super::equicord::open(OsStr::new(url));
    };
    let page = g.child(page, g.rich_text(&[source, (&hash, commit)], 14.0, LINK, open_url));
    let page = g.child(page, g.divider());
    let state = STATE.lock().unwrap_or_else(|err| err.into_inner()).clone();
    let status = match &state {
        State::Idle | State::Checking => "Checking for updates...",
        State::UpToDate => "You're running the latest version of Okcord.",
        State::Newer(_) => {
            "Your local copy has more recent commits than the remote repository. This usually happens when you've made local changes. Please stash or reset them before updating."
        }
        State::Outdated(text, ..) => text,
        State::Updating(status) => status,
        State::Updated if !is_installed() => {
            "Successfully updated. Run try-once.bat again to use it, or install.bat to keep it."
        }
        State::Updated => "Successfully updated. Restart now to apply the changes?",
        State::Failed(_) => "Could not complete the update check.",
    };
    let page = g.child(
        page,
        g.heading(SharedString::new("Updates"), SharedString::owned(status)),
    );
    let page = if let State::Failed(message) = &state {
        let notice = g.rich_text(&[(message, None)], 14.0, RED, open_url);
        g.child(page, g.notice("icons/Warning.svg", RED, notice))
    } else {
        page
    };
    let row = g.style(g.flex(g.div()), |style| style.px::<2>(style.layout.gap, 8.0));
    let page = match &state {
        State::Idle | State::Checking => g.child(
            page,
            g.button_with(row, "Checking...", PRIMARY, SMALL, false, None, true, check),
        ),
        State::Updating(label) => {
            let row = g.button_with(row, "Check for Updates", SECONDARY, SMALL, false, None, true, check);
            g.child(
                page,
                g.button_with(row, label, PRIMARY, SMALL, false, None, true, update),
            )
        }
        State::Updated if !is_installed() => page,
        State::Updated => g.child(
            page,
            g.button_with(row, "Restart", PRIMARY, SMALL, false, None, false, relaunch::request),
        ),
        State::Outdated(..) => {
            let row = g.button_with(row, "Check for Updates", SECONDARY, SMALL, false, None, false, check);
            g.child(
                page,
                g.button_with(row, "Update Now", PRIMARY, SMALL, false, None, false, update),
            )
        }
        _ => g.child(
            page,
            g.button_with(row, "Check for Updates", PRIMARY, SMALL, false, None, false, check),
        ),
    };
    let page = match &state {
        State::Newer(commits) | State::Outdated(_, commits, _) => {
            let list = commits.iter().fold(g.stack(8.0), |list, entry| {
                let target = super::LOG_IDS.get(&format!("commit\x1f{}", entry.url)).ok();
                let header = g.rich_text(&[(&entry.short, target), (&entry.by, None)], 12.0, LINK, open_url);
                let card = g.child(g.card(4.0, 12.0, SURFACE, true), header);
                g.child(list, g.child(card, g.text(&entry.message, 14.0, 0.0, TEXT)))
            });
            g.child(page, list)
        }
        _ => page,
    };
    g.center(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
    }

    fn release(tag: &str) -> Value {
        serde_json::json!({
            "tag_name": tag,
            "assets": [
                { "name": "okcord-win-x64.zip", "size": 1, "digest": "sha256:00", "browser_download_url": "https://x/zip" },
                { "name": ASSET, "size": 5, "digest": "sha256:ab", "browser_download_url": "https://x/library" },
            ],
        })
    }

    #[test]
    fn only_a_higher_version_is_newer() {
        assert!(is_newer("0.3.0", "0.2.9") && is_newer("0.2.10", "0.2.9") && is_newer("1.0.0", "0.9.9"));
        for (version, than) in [
            ("0.2.1", "0.2.1"),
            ("0.2.0", "0.2.1"),
            ("devbuild", "0.2.1"),
            ("0.3", "0.2.1"),
            ("0.3.0.1", "0.2.1"),
        ] {
            assert!(!is_newer(version, than), "{version}");
        }
        assert!(parts(VERSION).is_some());
    }

    #[test]
    fn a_release_without_the_library_or_its_checksum_gives_no_download() {
        let download = download_in(&release("v0.3.0"), "0.3.0").unwrap();
        assert_eq!(
            (download.url.as_str(), download.size, download.sha256.as_str()),
            ("https://x/library", 5, "ab")
        );
        let mut without_sum = release("v0.3.0");
        without_sum["assets"][1]["digest"] = Value::Null;
        assert_eq!(download_in(&without_sum, "0.3.0"), None);
        without_sum["assets"][1]["name"] = "other".into();
        assert_eq!(download_in(&without_sum, "0.3.0"), None);
    }

    #[test]
    fn a_download_is_only_unpacked_when_its_checksum_matches() {
        let library: &[u8] = if cfg!(windows) {
            b"MZ library okcord-version:9.9.9;"
        } else {
            b"\x7fELF library okcord-version:9.9.9;"
        };
        let packed = |bytes: &[u8]| {
            let bytes = miniz_oxide::deflate::compress_to_vec_zlib(bytes, 6);
            let sha256 = Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let size = bytes.len();
            (
                bytes,
                Download {
                    version: "9.9.9".into(),
                    url: String::new(),
                    size,
                    sha256,
                },
            )
        };
        let (mut bytes, download) = packed(library);
        if !cfg!(target_os = "macos") {
            assert_eq!(unpack(&bytes, &download).as_deref(), Ok(library));
        }
        assert!(unpack(&bytes[..bytes.len() - 1], &download).is_err());
        bytes[3] ^= 1;
        assert!(unpack(&bytes, &download).is_err());
        for other in [
            &b"<html> okcord-version:9.9.9;"[..],
            b"MZ okcord-version:9.9.8;",
            b"\x7fELF okcord-version:9.9.8;",
        ] {
            let (bytes, download) = packed(other);
            assert!(unpack(&bytes, &download).is_err());
        }
        assert!(says_version(OKCORD_VERSION_MARK.as_bytes(), VERSION));
    }

    #[test]
    fn an_update_that_failed_is_taken_back_once() {
        let dir = std::env::temp_dir().join(format!("okcord-take-back-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let live = dir.join("version.dll");
        fs::write(&live, b"one").unwrap();
        assert!(!restore(&live));
        replace(&live, b"two").unwrap();
        assert_eq!(fs::read(&live).unwrap(), b"two");
        assert!(restore(&live));
        assert_eq!(fs::read(&live).unwrap(), b"one");
        assert_eq!(beside(&live, BAD).len(), 1);
        assert!(!restore(&live));
        assert_eq!(fs::read(&live).unwrap(), b"one");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_loaded_dll_is_replaced_and_its_leftover_kept_aside() {
        use std::os::windows::ffi::OsStrExt;
        let dir = std::env::temp_dir().join(format!("eq-updater-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let live = dir.join("version.dll");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        fs::copy(system.join("version.dll"), &live).unwrap();
        let name: Vec<u16> = live.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a copy of a system DLL with no side effects on load, freed below.
        let handle = unsafe { LoadLibraryW(name.as_ptr()) };
        assert!(!handle.is_null());
        assert!(fs::write(&live, b"MZ new").is_err());

        replace(&live, b"MZ new").unwrap();
        assert_eq!(fs::read(&live).unwrap(), b"MZ new");
        let left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "version.dll")
            .collect();
        assert_eq!(left.len(), 1);
        assert!(left[0].starts_with("version.dll.old-"));

        replace(&live, b"MZ newer").unwrap();
        assert_eq!(fs::read(&live).unwrap(), b"MZ newer");
        // SAFETY: the handle came from LoadLibraryW above.
        unsafe { FreeLibrary(handle) };
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_check_runs_while_one_is_under_way_or_an_update_waits_for_its_restart() {
        for state in [State::Checking, State::Updating("Downloading"), State::Updated] {
            assert!(!may_check(&state));
        }
        for state in [
            State::Idle,
            State::UpToDate,
            State::Newer(Vec::new()),
            State::Outdated("1 update available".to_owned(), Vec::new(), None),
            State::Failed("made-up failure".into()),
        ] {
            assert!(may_check(&state));
        }
    }

    #[test]
    fn a_failed_command_reports_its_last_line() {
        let dir = std::env::temp_dir().join(format!("eq-updater-run-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let err = run(&dir, &["git", "rev-parse", "--is-inside-work-tree"]).unwrap_err();
        assert!(
            err.starts_with("git rev-parse failed: fatal: not a git repository"),
            "{err}"
        );
        assert!(run(&dir, &["git", "--version"]).unwrap().starts_with("git version"));
        assert!(run(&dir, &["equicord-no-such-program"]).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_loaded_module_is_found() {
        let live = module().unwrap();
        assert!(live.is_absolute() && live.is_file(), "{}", live.display());
    }
}
