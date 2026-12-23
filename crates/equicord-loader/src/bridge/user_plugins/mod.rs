// The plugins a user puts into the plugins folder: a folder with an index.ts, a single source file,
// or a finished bundle. Sources are compiled here, so nobody needs a toolchain to install one.

pub(super) mod archive;
#[cfg(feature = "quickjs")]
mod compiler;
pub(crate) mod install;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use super::{Source, parse_cow, plugins};
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};
use crate::{home, log};

pub(super) type Files = BTreeMap<String, String>;

const COMPILER: &str = include_str!("../../../../../dist/user-plugins/compile.js");
pub(super) const ENTRIES: [&str; 4] = ["index.ts", "index.tsx", "index.js", "index.jsx"];
const EXTENSIONS: [&str; 5] = ["ts", "tsx", "js", "jsx", "json"];
// Where an installed plugin came from, next to its source.
const ORIGIN: &str = "okcord.json";
const REFUSED: &str = "// refused: ";
const MOST_FILES: usize = 400;
const MOST_BYTES: u64 = 4 << 20;
const MOST_DEPTH: usize = 6;

/// One thing in the plugins folder, as the settings page shows it.
#[derive(Clone)]
pub(crate) struct Entry {
    /// Its file or folder name.
    pub file: String,
    pub plugin: Option<String>,
    pub error: Option<String>,
    /// The link it was installed from.
    pub origin: Option<String>,
}

static KNOWN: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

pub(crate) fn folder() -> PathBuf {
    home().join("plugins")
}

pub(crate) fn entries() -> Vec<Entry> {
    KNOWN.lock().unwrap_or_else(|err| err.into_inner()).clone()
}

/// The plugin in the folder with this name, whether it loaded or not.
pub(crate) fn entry(plugin: &str) -> Option<Entry> {
    entries()
        .into_iter()
        .find(|entry| entry.plugin.as_deref() == Some(plugin))
}

fn remember(entry: Entry) {
    let mut known = KNOWN.lock().unwrap_or_else(|err| err.into_inner());
    match known.iter_mut().find(|other| other.file == entry.file) {
        Some(slot) => *slot = entry,
        None => known.push(entry),
    }
}

fn forget(file: &str) {
    KNOWN
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .retain(|entry| entry.file != file);
}

/// The engine could not run a user plugin that compiled.
pub(super) fn failed(plugin: &str, error: &str) {
    let mut known = KNOWN.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(entry) = known.iter_mut().find(|entry| entry.plugin.as_deref() == Some(plugin)) {
        entry.error = Some(error.lines().next().unwrap_or_default().to_owned());
    }
}

fn is_source(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| EXTENSIONS.contains(&extension))
}

fn has_index(dir: &Path) -> bool {
    ENTRIES.iter().any(|entry| dir.join(entry).is_file())
}

// Everything that can be a plugin, and folders that lack an index, to say so. A name with a dot in front is an install under way or a tool's own folder.
fn found() -> Vec<(String, PathBuf)> {
    let mut found: Vec<_> = fs::read_dir(folder())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, path)| {
            !name.starts_with('.')
                && (path.is_dir() || is_source(path) && path.extension().is_some_and(|extension| extension != "json"))
        })
        .collect();
    found.sort();
    found
}

fn walk(root: &Path, dir: &Path, depth: usize, each: &mut dyn FnMut(&str, &Path, &fs::Metadata) -> bool) -> bool {
    let mut entries: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    entries.into_iter().all(|entry| {
        let path = entry.path();
        let name = entry.file_name();
        let skipped = name.to_string_lossy().starts_with('.') || name == "node_modules" || name == ORIGIN;
        let Some(meta) = (!skipped).then(|| fs::metadata(&path).ok()).flatten() else {
            return true;
        };
        if meta.is_dir() {
            return depth == 0 || walk(root, &path, depth - 1, each);
        }
        let Some(relative) = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .filter(|_| is_source(&path))
        else {
            return true;
        };
        each(&relative.replace('\\', "/"), &path, &meta)
    })
}

/// Every plugin in the folder with a number that changes when one of its files does.
pub(super) fn stamps() -> BTreeMap<String, u64> {
    let stamp = |hash: u64, name: &str, meta: &fs::Metadata| {
        let changed = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_nanos() as u64);
        let hash = fnv1a_64(hash, name.as_bytes());
        fnv1a_64(fnv1a_64(hash, &changed.to_le_bytes()), &meta.len().to_le_bytes())
    };
    found()
        .into_iter()
        .map(|(name, path)| {
            let mut hash = FNV1A_64_OFFSET;
            if path.is_dir() {
                if !has_index(&path) {
                    return (name, 0);
                }
                let mut seen = 0;
                walk(&path, &path, MOST_DEPTH, &mut |relative, _, meta| {
                    hash = stamp(hash, relative, meta);
                    seen += 1;
                    seen <= MOST_FILES
                });
            } else if let Ok(meta) = fs::metadata(&path) {
                hash = stamp(hash, &name, &meta);
            }
            (name, hash)
        })
        .collect()
}

fn read(name: &str, path: &Path) -> Result<Files, String> {
    if !path.is_dir() {
        let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
        return Ok(Files::from([(name.to_owned(), text)]));
    }
    if !has_index(path) {
        return Err("it has no index.ts. Maybe the plugin is one folder deeper".to_owned());
    }
    let mut files = Files::new();
    let mut error = None;
    let mut bytes = 0;
    walk(path, path, MOST_DEPTH, &mut |relative, path, meta| {
        bytes += meta.len();
        if files.len() >= MOST_FILES || bytes > MOST_BYTES {
            error = Some("its folder has too many files".to_owned());
            return false;
        }
        match fs::read_to_string(path) {
            Ok(text) => {
                files.insert(relative.to_owned(), text);
                true
            }
            Err(err) => {
                error = Some(format!("{relative} could not be read: {err}"));
                false
            }
        }
    });
    error.map_or(Ok(files), Err)
}

fn is_bundle(files: &Files) -> bool {
    let mut texts = files.iter();
    matches!((texts.next(), texts.next()), (Some((name, text)), None) if name.ends_with(".js") && text.starts_with("// @name "))
}

/// Compiles plugins, keeping one compiler for a run over many of them.
#[derive(Default)]
pub(super) struct Bundler {
    #[cfg(feature = "quickjs")]
    compiler: Option<compiler::Compiler>,
}

impl Bundler {
    #[cfg(feature = "quickjs")]
    pub(super) fn compile(&mut self, files: &Files) -> Result<String, String> {
        if self.compiler.is_none() {
            self.compiler = Some(compiler::Compiler::new(COMPILER)?);
        }
        let compiled = self.compiler.as_ref().unwrap().compile(files);
        if compiled.is_err() {
            // One that ran out of memory or time is not used again.
            self.compiler = None;
        }
        compiled
    }

    #[cfg(not(feature = "quickjs"))]
    pub(super) fn compile(&mut self, _: &Files) -> Result<String, String> {
        Err("this build only takes bundled plugins".to_owned())
    }

    // The bundle of the last start is used again while neither the source nor the compiler changed.
    fn bundle(&mut self, name: &str, files: &Files) -> Result<String, String> {
        if is_bundle(files) {
            return Ok(files.values().next().cloned().unwrap_or_default());
        }
        let mut hash = fnv1a_64(FNV1A_64_OFFSET, COMPILER.as_bytes());
        for (path, text) in files {
            hash = fnv1a_64(fnv1a_64(hash, path.as_bytes()), &[0]);
            hash = fnv1a_64(fnv1a_64(hash, text.as_bytes()), &[0]);
        }
        let mark = format!("// {hash:016x}\n");
        let cached = home().join("cache").join("user-plugins").join(format!("{name}.js"));
        if let Ok(text) = fs::read_to_string(&cached)
            && let Some(kept) = text.strip_prefix(&mark)
        {
            return match kept.strip_prefix(REFUSED) {
                Some(reason) => Err(reason.to_owned()),
                None => Ok(kept.to_owned()),
            };
        }
        let bundle = self.compile(files);
        // A refusal is kept too. One that took the whole time limit would hold up every start again.
        let kept = match &bundle {
            Ok(bundle) => format!("{mark}{bundle}"),
            Err(reason) => format!("{mark}{REFUSED}{reason}"),
        };
        let stored = cached
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&cached, kept));
        if let Err(err) = stored {
            log(&format!("plugins: the bundle of {name} could not be kept: {err}"));
        }
        bundle
    }

    /// Reads one plugin of the folder and notes for the settings page how that went.
    pub(super) fn load(&mut self, file: &str) -> Option<Source> {
        let path = folder().join(file);
        let mut entry = Entry {
            file: file.to_owned(),
            origin: origin(&path),
            // What it ran as before stays loaded when the new source does not compile.
            plugin: entries()
                .into_iter()
                .find(|entry| entry.file == file)
                .and_then(|entry| entry.plugin),
            error: None,
        };
        let source = read(file, &path)
            .and_then(|files| self.bundle(file, &files))
            .and_then(|code| parse_cow(code.into(), true));
        let source = source.and_then(|source| {
            let named = |other: &Entry| other.plugin.as_deref() == Some(&source.name);
            if let Some(other) = entries().into_iter().find(|other| other.file != file && named(other)) {
                return Err(format!("{} already has a plugin named {}", other.file, source.name));
            }
            if plugins::all()
                .iter()
                .any(|plugin| plugin.name == source.name && !plugin.userplugin && !super::is_builtin(&source.name))
            {
                return Err(format!(
                    "{} is the name of a plugin that can't be replaced",
                    source.name
                ));
            }
            entry.plugin = Some(source.name.clone());
            // The user turns a plugin of their own on, and can always turn it off.
            Ok(Source {
                enabled: false,
                required: false,
                ..source
            })
        });
        if let Err(err) = &source {
            log(&format!("plugins: {file} in the plugins folder was not loaded: {err}"));
            entry.error = Some(err.clone());
        }
        remember(entry);
        source.ok()
    }
}

fn origin(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path.join(ORIGIN)).ok()?;
    let origin: serde_json::Value = serde_json::from_str(&text).ok()?;
    origin["link"].as_str().map(str::to_owned)
}

#[cfg(all(windows, not(test)))]
use crate::start_guard::is_retry;

#[cfg(any(not(windows), test))]
fn is_retry() -> bool {
    false
}

/// Every plugin in the folder that can run.
pub(super) fn sources() -> Vec<Source> {
    if is_retry() {
        for (file, path) in found() {
            log(&format!("plugins: {file} sits this start out, the last one failed"));
            remember(Entry {
                file,
                origin: origin(&path),
                plugin: None,
                error: Some(
                    "not loaded, because Discord closed while it was starting. It is tried again at the next start."
                        .to_owned(),
                ),
            });
        }
        return Vec::new();
    }
    let mut bundler = Bundler::default();
    found()
        .into_iter()
        .filter_map(|(name, _)| bundler.load(&name))
        .collect()
}

/// A plugin left the folder. Returns the name it ran under.
pub(super) fn removed(file: &str) -> Option<String> {
    let entry = entries().into_iter().find(|entry| entry.file == file)?;
    forget(file);
    let _ = fs::remove_file(home().join("cache").join("user-plugins").join(format!("{file}.js")));
    entry.plugin
}
