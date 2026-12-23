// Installs, updates and removes plugins of the plugins folder from the settings page.

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;

use super::{Bundler, ENTRIES, Files, MOST_BYTES, MOST_FILES, ORIGIN, archive, entries, entry, folder, is_source};
use crate::api::settings_model;
use crate::bridge::parse_cow;
use crate::plugin_api::notifications::show_with_kind;

type Result<T> = std::result::Result<T, String>;

const SUCCESS: u8 = 1;
const FAILURE: u8 = 3;
const NOT_A_PLUGIN: &str = "This is not a link to a plugin. Paste the link to a GitHub repository, to a folder in one, or to a .ts or .js file.";

static BUSY: AtomicBool = AtomicBool::new(false);
static FAILED: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, PartialEq)]
enum Link {
    /// A repository, or the folder or file at `path` in it.
    Archive {
        url: String,
        path: String,
    },
    File {
        url: String,
        name: String,
    },
}

pub(crate) fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

/// Why the last install or update did not work.
pub(crate) fn last_failure() -> Option<String> {
    FAILED.lock().unwrap_or_else(|err| err.into_inner()).clone()
}

pub(crate) fn forget_failure() {
    *FAILED.lock().unwrap_or_else(|err| err.into_inner()) = None;
}

fn decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let digit = |byte: u8| char::from(byte).to_digit(16).map(|digit| digit as u8);
        out.push(digit(bytes.next()?)? << 4 | digit(bytes.next()?)?);
    }
    String::from_utf8(out).ok()
}

fn parse(link: &str) -> Result<Link> {
    let bad = || NOT_A_PLUGIN.to_owned();
    let link = link.trim().trim_start_matches("https://").trim_start_matches("www.");
    if link.contains("://") || link.contains(char::is_whitespace) {
        return Err(bad());
    }
    let page = link.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let (host, path) = page.split_once('/').ok_or_else(bad)?;
    let parts: Vec<&str> = path.split('/').collect();
    let repository = |user: &str, name: &str, reference: &str, path: &[&str]| {
        let name = name.strip_suffix(".git").unwrap_or(name);
        Ok(Link::Archive {
            url: format!("https://codeload.github.com/{user}/{name}/tar.gz/{reference}"),
            path: decode(&path.join("/")).ok_or_else(bad)?,
        })
    };
    let is_code = |name: &str| is_source(Path::new(name)) && !name.ends_with(".json");
    let file = |name: &str| {
        Ok::<_, String>(Link::File {
            url: format!("https://{link}"),
            name: decode(name).ok_or_else(bad)?,
        })
    };
    match (host, &parts[..]) {
        ("github.com", [user, name]) => repository(user, name, "HEAD", &[]),
        ("github.com", [user, name, "tree" | "blob" | "raw", "refs", kind, reference, path @ ..]) => {
            repository(user, name, &format!("refs/{kind}/{reference}"), path)
        }
        ("github.com", [user, name, "tree" | "blob" | "raw", reference, path @ ..]) => {
            repository(user, name, reference, path)
        }
        ("raw.githubusercontent.com", [user, name, "refs", kind, reference, path @ ..]) => {
            repository(user, name, &format!("refs/{kind}/{reference}"), path)
        }
        ("raw.githubusercontent.com", [user, name, reference, path @ ..]) if !path.is_empty() => {
            repository(user, name, reference, path)
        }
        ("github.com", [_, _, "releases", .., name]) if is_code(name) => Ok(file(name)?),
        ("github.com", _) => Err(bad()),
        ("gist.github.com", [user, id]) => Ok(Link::File {
            url: format!("https://gist.github.com/{user}/{id}/raw"),
            name: "index.ts".to_owned(),
        }),
        (_, [.., name]) if is_code(name) => Ok(file(name)?),
        _ => Err(bad()),
    }
}

// Names Windows can store that stay in the folder they are written to.
fn is_plain(path: &str) -> bool {
    path.split('/').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with(['.', ' '])
            && !part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            && !part.contains(char::is_control)
    })
}

/// The plugin at `path` in a repository. A repository with one plugin needs no path.
fn pick(packed: archive::Packed, path: &str) -> Result<Files> {
    let folder_of = |file: &str| file.rsplit_once('/').map_or("", |(folder, _)| folder).to_owned();
    let is_entry = |file: &str| ENTRIES.contains(&file.rsplit('/').next().unwrap_or(file));
    let has = |file: &str| packed.iter().any(|(name, _)| name == file);
    // The link of an index.ts stands for its folder, that of another file for the file.
    let single = !path.is_empty() && has(path) && !is_entry(path);
    let root = if has(path) { folder_of(path) } else { path.to_owned() };
    let within = |file: &str| {
        root.is_empty()
            || file
                .strip_prefix(root.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    };
    let mut plugins: Vec<String> = packed
        .iter()
        .filter(|(file, _)| within(file) && is_entry(file))
        .map(|(file, _)| folder_of(file))
        .collect();
    plugins.sort_by_key(|folder| {
        (
            folder.matches('/').count() + usize::from(!folder.is_empty()),
            folder.clone(),
        )
    });
    plugins.dedup();
    // An index.ts below a plugin's own folder is a part of that plugin.
    let mut roots: Vec<String> = Vec::new();
    for folder in plugins {
        let inside = |root: &String| root.is_empty() || folder.starts_with(&format!("{root}/"));
        if !roots.iter().any(inside) {
            roots.push(folder);
        }
    }
    let folder = match &roots[..] {
        _ if single => root.clone(),
        [folder] => folder.clone(),
        [] => return Err("There is no plugin at this link, a plugin is a folder with an index.ts.".to_owned()),
        many => {
            let names: Vec<_> = many
                .iter()
                .take(8)
                .map(|folder| folder.rsplit('/').next().unwrap_or(folder))
                .collect();
            let more = if many.len() > names.len() { " and more" } else { "" };
            return Err(format!(
                "There are {} plugins at this link: {}{more}. Open the folder of the one you want and paste its link.",
                many.len(),
                names.join(", ")
            ));
        }
    };
    let mut files = Files::new();
    let mut bytes = 0;
    for (file, data) in packed {
        let relative = match folder.is_empty() {
            true => Some(file.as_str()),
            false => file.strip_prefix(&format!("{folder}/")),
        };
        let Some(relative) = relative
            .filter(|_| !single || file == path)
            .filter(|path| is_plain(path))
        else {
            continue;
        };
        if relative.contains("node_modules/") || relative == ORIGIN {
            continue;
        }
        bytes += data.len() as u64;
        if files.len() >= MOST_FILES || bytes > MOST_BYTES {
            return Err("The plugin at this link has too many files.".to_owned());
        }
        let text = String::from_utf8(data).map_err(|_| format!("{relative} is not a text file"))?;
        files.insert(relative.to_owned(), text);
    }
    Ok(files)
}

fn download(link: &str) -> Result<Files> {
    match parse(link)? {
        Link::Archive { url, path } => {
            let response = archive::fetch(&url)?;
            pick(
                archive::unpack(&response.bytes, |file| is_source(Path::new(file)))?,
                &path,
            )
        }
        Link::File { url, name } => {
            let response = archive::fetch(&url)?;
            let text = String::from_utf8(response.bytes).map_err(|_| "the file is not text".to_owned())?;
            let name = if text.starts_with("// @name ") {
                "index.js"
            } else {
                &name
            };
            Ok(Files::from([(name.to_owned(), text)]))
        }
    }
}

// The folder is written next to its place and moved there, so the plugins folder never holds half of one.
fn store(target: &Path, link: &str, files: &Files) -> std::io::Result<()> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let staged = folder().join(format!(".new-{name}"));
    let old = folder().join(format!(".old-{name}"));
    let clear = |dir: &Path| match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    };
    clear(&staged)?;
    clear(&old)?;
    for (path, text) in files {
        let path = staged.join(path);
        fs::create_dir_all(path.parent().unwrap_or(&staged))?;
        fs::write(path, text)?;
    }
    fs::write(staged.join(ORIGIN), json!({ "link": link }).to_string())?;
    let replaced = target.exists();
    if replaced {
        fs::rename(target, &old)?;
    }
    if let Err(err) = fs::rename(&staged, target) {
        if replaced {
            let _ = fs::rename(&old, target);
        }
        return Err(err);
    }
    let _ = clear(&old);
    Ok(())
}

/// Downloads the plugin, checks that it compiles and puts it into the folder. `expected` is the
/// name an update has to keep. Returns the name and whether something changed.
fn fetch(link: &str, expected: Option<&str>) -> Result<(String, bool)> {
    let mut files = download(link)?;
    // A single file becomes the index of its folder, whatever it is called.
    if files.len() == 1
        && let Some((name, text)) = files.pop_first()
    {
        let extension = name.rsplit('.').next().unwrap_or("ts");
        files.insert(format!("index.{extension}"), text);
    }
    let bundled = files.get("index.js").filter(|text| text.starts_with("// @name "));
    let code = match bundled {
        Some(bundle) => bundle.clone(),
        None => Bundler::default()
            .compile(&files)
            .map_err(|err| format!("This plugin does not work here: {err}."))?,
    };
    let name = parse_cow(code.into(), true)?.name;
    match expected {
        Some(expected) if expected != name => {
            return Err(format!(
                "The plugin at the link is now called {name}. Remove {expected} and install that one."
            ));
        }
        Some(_) => {}
        None if crate::plugins::all()
            .iter()
            .any(|plugin| plugin.name == name && !plugin.userplugin) =>
        {
            return Err(format!("Okcord already has a plugin named {name}."));
        }
        None => {}
    }
    // The user may have renamed the folder.
    let known = entry(&name).map_or_else(|| name.clone(), |entry| entry.file);
    let target = folder().join(&known);
    let from = super::origin(&target);
    if target.exists() && from.is_none() {
        return Err(format!(
            "{known} is already in your plugins folder and was not installed from a link. Move it away first."
        ));
    }
    let changed = super::read(&known, &target).ok().as_ref() != Some(&files);
    // An install writes the same files again, which loads a plugin that was left out.
    if changed || expected.is_none() || from.as_deref() != Some(link) {
        store(&target, link, &files).map_err(|err| format!("{name} could not be saved: {err}"))?;
    }
    Ok((name, changed))
}

fn run(work: impl FnOnce() -> Result<String> + Send + 'static) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    forget_failure();
    let done = |result: Result<String>| {
        match result {
            Ok(text) => show_with_kind(text, SUCCESS),
            Err(err) => {
                let mut err = err;
                if let Some(first) = err.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                show_with_kind(err.clone(), FAILURE);
                *FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(err);
            }
        }
        BUSY.store(false, Ordering::Release);
        crate::bridge::refresh_settings();
    };
    let spawned = std::thread::Builder::new()
        .name("okcord-plugin-install".to_owned())
        .stack_size(4 << 20)
        .spawn(move || done(work()));
    if let Err(err) = spawned {
        done(Err(format!("the install could not start: {err}")));
    }
}

/// Installs the plugin at a link and turns it on. The user agreed to run it when they pressed the button.
pub(crate) fn install(link: &str) {
    let link = link.trim().to_owned();
    run(move || {
        parse(&link)?;
        show_with_kind("Downloading the plugin...", 0);
        let (name, _) = fetch(&link, None)?;
        settings_model::set(&format!("plugins.{name}.enabled"), true);
        Ok(format!("Installed {name} and turned it on."))
    });
}

pub(crate) fn update(plugin: &str) {
    let Some((plugin, link)) = entry(plugin).and_then(|entry| Some((entry.plugin?, entry.origin?))) else {
        return;
    };
    run(move || {
        Ok(match fetch(&link, Some(&plugin))? {
            (name, true) => format!("Updated {name}."),
            (name, false) => format!("{name} is up to date."),
        })
    });
}

/// Deletes a plugin that was installed from a link. What the user put there by hand is theirs to delete.
pub(crate) fn remove(file: &str) {
    let Some(entry) = entries()
        .into_iter()
        .find(|entry| entry.file == file && entry.origin.is_some())
    else {
        return;
    };
    forget_failure();
    let name = entry.plugin.unwrap_or(entry.file.clone());
    match fs::remove_dir_all(folder().join(&entry.file)) {
        Ok(()) => show_with_kind(format!("Removed {name}."), SUCCESS),
        Err(err) => show_with_kind(format!("{name} could not be removed: {err}"), FAILURE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::rest::{Response, set_test_mock};
    use crate::api::settings_model::tests::Home;

    fn archive_of(url: &str, path: &str) -> Result<Link> {
        Ok(Link::Archive {
            url: format!("https://codeload.github.com/{url}"),
            path: path.to_owned(),
        })
    }

    #[test]
    fn links_lead_to_the_download() {
        for (link, url, path) in [
            ("https://github.com/a/b", "a/b/tar.gz/HEAD", ""),
            (" github.com/a/b.git/ ", "a/b/tar.gz/HEAD", ""),
            (
                "https://github.com/a/b/tree/main/my%20plugin?tab=x#y",
                "a/b/tar.gz/main",
                "my plugin",
            ),
            (
                "https://github.com/a/b/blob/v1/x/index.ts",
                "a/b/tar.gz/v1",
                "x/index.ts",
            ),
            (
                "https://github.com/a/b/tree/refs/heads/dev/x",
                "a/b/tar.gz/refs/heads/dev",
                "x",
            ),
            (
                "https://raw.githubusercontent.com/a/b/main/x/index.ts",
                "a/b/tar.gz/main",
                "x/index.ts",
            ),
            (
                "https://raw.githubusercontent.com/a/b/refs/heads/main/x.ts",
                "a/b/tar.gz/refs/heads/main",
                "x.ts",
            ),
        ] {
            assert_eq!(parse(link), archive_of(url, path), "{link}");
        }
        let release = "https://github.com/a/b/releases/latest/download/plugin.js";
        assert!(matches!(parse(release), Ok(Link::File { url, .. }) if url == release));
        assert_eq!(
            parse("https://example.test/dir/plugin.ts?raw=1"),
            Ok(Link::File {
                url: "https://example.test/dir/plugin.ts?raw=1".to_owned(),
                name: "plugin.ts".to_owned(),
            })
        );
        for link in [
            "",
            "hello",
            "http://example.test/plugin.ts",
            "https://example.test/",
            "https://github.com/a",
            "https://github.com/a/b/issues/1",
            "https://github.com/a/b/tree/main/%zz",
            "https://example.test/a.json",
        ] {
            assert!(parse(link).is_err(), "{link}");
        }
    }

    fn packed(files: &[&str]) -> archive::Packed {
        files
            .iter()
            .map(|file| ((*file).to_owned(), file.as_bytes().to_vec()))
            .collect()
    }

    fn picked(files: &[&str], path: &str) -> Result<Vec<String>> {
        pick(packed(files), path).map(|files| files.into_keys().collect())
    }

    #[test]
    fn a_plugin_is_found_in_its_repository() {
        assert_eq!(
            picked(&["index.ts", "util/index.ts", ".github/a.ts"], "").unwrap(),
            ["index.ts", "util/index.ts"]
        );
        assert_eq!(
            picked(&["a/index.ts", "a/b.ts", "c.ts"], "").unwrap(),
            ["b.ts", "index.ts"]
        );
        let many = ["p/one/index.ts", "p/one/x.ts", "p/onemore/index.ts", "p/two.ts"];
        assert_eq!(picked(&many, "p/one").unwrap(), ["index.ts", "x.ts"]);
        assert_eq!(picked(&many, "p/one/index.ts").unwrap(), ["index.ts", "x.ts"]);
        assert_eq!(picked(&many, "p/two.ts").unwrap(), ["two.ts"]);
        assert!(
            picked(&many, "")
                .unwrap_err()
                .contains("2 plugins at this link: one, onemore.")
        );
        assert!(picked(&many, "q").unwrap_err().contains("no plugin"));
        // Nothing leaves the folder, whatever the archive says.
        assert_eq!(
            picked(&["index.ts", "../x.ts", "a\\b.ts", "C:/x.ts"], "").unwrap(),
            ["index.ts"]
        );
    }

    #[cfg(feature = "quickjs")]
    #[test]
    fn a_link_is_installed_updated_and_removed() {
        let home = Home::new("user-plugins-install");
        let link = "https://example.test/plugin.ts";
        let serve = |name: &str, more: &str| {
            let text = format!(
                "import definePlugin from \"@utils/types\";\ndefinePlugin({{ name: \"{name}\", description: \"\", authors: [] }});\n{more}"
            );
            set_test_mock(Some(move |_: &serde_json::Value| {
                Ok(Response {
                    status: 200,
                    headers: Default::default(),
                    text: String::new(),
                    bytes: text.clone().into_bytes(),
                })
            }));
        };
        serve("LinkedOne", "");
        assert_eq!(fetch(link, None), Ok(("LinkedOne".to_owned(), true)));
        assert_eq!(super::super::sources().len(), 1);
        fs::rename(home.join("plugins/LinkedOne"), home.join("plugins/renamed")).unwrap();
        super::super::removed("LinkedOne");
        assert_eq!(super::super::sources().len(), 1);
        assert_eq!(fetch(link, Some("LinkedOne")), Ok(("LinkedOne".to_owned(), false)));
        serve("LinkedOne", "// newer");
        assert_eq!(fetch(link, Some("LinkedOne")), Ok(("LinkedOne".to_owned(), true)));
        let index = home.join("plugins/renamed/index.ts");
        assert!(!home.join("plugins/LinkedOne").exists());
        assert!(fs::read_to_string(&index).unwrap().ends_with("// newer"));
        // A new version that is broken or another plugin leaves the old one alone.
        serve("LinkedOne", "import { a } from \"react\"; a();");
        assert!(
            fetch(link, Some("LinkedOne"))
                .unwrap_err()
                .contains("does not work here")
        );
        serve("Another", "");
        assert!(
            fetch(link, Some("LinkedOne"))
                .unwrap_err()
                .contains("now called Another")
        );
        assert!(fs::read_to_string(&index).unwrap().ends_with("// newer"));
        crate::api::rest::clear_test_mock();
        assert_eq!(super::super::sources().len(), 1);
        assert_eq!(entry("LinkedOne").unwrap().origin.as_deref(), Some(link));
        remove("renamed");
        assert!(!index.exists());
        assert_eq!(super::super::removed("renamed").as_deref(), Some("LinkedOne"));
    }

    #[cfg(feature = "quickjs")]
    #[test]
    fn a_folder_the_user_made_is_never_replaced() {
        let home = Home::new("user-plugins-by-hand");
        let mine = home.join("plugins/Mine/index.ts");
        fs::create_dir_all(mine.parent().unwrap()).unwrap();
        fs::write(&mine, "half written").unwrap();
        set_test_mock(Some(|_: &serde_json::Value| {
            Ok(Response {
                status: 200,
                headers: Default::default(),
                text: String::new(),
                bytes: b"import d from \"@utils/types\"; d({ name: \"Mine\", description: \"\", authors: [] });"
                    .to_vec(),
            })
        }));
        for expected in [None, Some("Mine")] {
            let error = fetch("https://example.test/plugin.ts", expected).unwrap_err();
            assert!(error.contains("Move it away first"), "{error}");
        }
        crate::api::rest::clear_test_mock();
        assert_eq!(fs::read_to_string(&mine).unwrap(), "half written");
    }
}
