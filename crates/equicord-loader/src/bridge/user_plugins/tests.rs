use std::fs;

use super::archive::unpack;
use super::*;
use crate::api::settings_model::tests::Home;

const INDEX: &str = r#"
import { definePluginSettings } from "@api/Settings";
import definePlugin, { OptionType } from "@utils/types";
import type { Unknown } from "@somewhere/types";
import { greet, type Greeting } from "./greet";
import data from "./data.json";

enum Kind { Loud = "loud" }
const settings = definePluginSettings({ name: { type: OptionType.STRING, description: "Who", default: data.name } });

export default definePlugin({
    name: "HelloUser",
    description: `Says ${greet(Kind.Loud)}
to you`,
    authors: [{ name: "Some One", id: 123456789012345678n }],
    tags: ["Fun"],
    required: true,
    enabledByDefault: true,
    settings,
    start() { const it = greet(settings.store.name) satisfies Greeting as Unknown; },
});
"#;

fn plugin() -> Files {
    Files::from([
        ("index.ts".to_owned(), INDEX.to_owned()),
        (
            "greet/index.ts".to_owned(),
            "export type Greeting = string;\nexport const greet = (name: string): Greeting => `hello ${name}`;"
                .to_owned(),
        ),
        ("data.json".to_owned(), r#"{"name":"you"}"#.to_owned()),
    ])
}

fn write(home: &Path, folder: &str, files: &Files) {
    for (path, text) in files {
        let path = home.join("plugins").join(folder).join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn clear() {
    KNOWN.lock().unwrap_or_else(|err| err.into_inner()).clear();
}

#[cfg(feature = "quickjs")]
fn refusal(index: &str) -> String {
    let files = Files::from([("index.ts".to_owned(), index.to_owned())]);
    Bundler::default().compile(&files).unwrap_err()
}

#[cfg(feature = "quickjs")]
#[test]
fn a_typescript_folder_becomes_a_plugin() {
    let home = Home::new("user-plugins");
    clear();
    write(&home, "hello", &plugin());
    write(&home, ".git", &plugin());
    write(&home, "notes", &Files::from([("readme.txt".to_owned(), String::new())]));
    let sources = sources();
    assert_eq!(sources.len(), 1);
    let source = &sources[0];
    assert_eq!(source.name, "HelloUser");
    assert_eq!(source.manifest["description"], "Says hello loud to you");
    assert_eq!(
        (source.authors[0].name, source.authors[0].id),
        ("Some One", 123_456_789_012_345_678)
    );
    assert!(source.userplugin && !source.enabled && !source.required);
    let entry = entry("HelloUser").unwrap();
    assert_eq!((entry.file.as_str(), entry.error), ("hello", None));
    assert!(entries()[1].error.as_ref().unwrap().contains("one folder deeper"));

    // The next start takes the kept bundle, a changed source does not.
    let kept = home.join("cache/user-plugins/hello.js");
    let bundle = fs::read_to_string(&kept).unwrap();
    fs::write(&kept, bundle.replace("@tags Fun", "@tags Kept")).unwrap();
    assert_eq!(super::sources()[0].tags, ["Kept"]);
    fs::write(home.join("plugins/hello/data.json"), r#"{"name":"me"}"#).unwrap();
    assert_eq!(super::sources()[0].tags, ["Fun"]);

    // So is a refusal.
    fs::write(home.join("plugins/hello/data.json"), "{").unwrap();
    assert!(super::sources().is_empty());
    let refused = fs::read_to_string(&kept).unwrap();
    fs::write(&kept, format!("{refused} kept")).unwrap();
    assert!(super::sources().is_empty());
    assert!(entries()[0].error.as_ref().unwrap().ends_with(" kept"));
    clear();
}

#[cfg(feature = "quickjs")]
#[test]
fn two_plugins_can_not_share_a_name() {
    let home = Home::new("user-plugins-twice");
    clear();
    write(&home, "a", &plugin());
    write(&home, "b", &plugin());
    assert_eq!(sources().len(), 1);
    let known = entries();
    assert_eq!(known[0].error, None);
    assert_eq!(
        known[1].error.as_deref(),
        Some("a already has a plugin named HelloUser")
    );
    // The one that never ran does not take the other with it.
    assert_eq!(removed("b"), None);
    assert_eq!(removed("a").as_deref(), Some("HelloUser"));
    clear();
}

#[cfg(feature = "quickjs")]
#[test]
fn a_plugin_that_can_not_run_here_says_why() {
    let plugin = |field: &str| {
        format!(
            "import definePlugin from \"@utils/types\"; definePlugin({{ name: \"A\", description: \"\", authors: [], {field} }});"
        )
    };
    for (index, expected) in [
        (
            "import { UserStore } from \"@webpack/common\"; console.log(UserStore);".to_owned(),
            "it needs @webpack/common from the old Electron Discord",
        ),
        (
            "import { x } from \"@api/Nothing\"; x();".to_owned(),
            "it needs @api/Nothing, which Okcord does not have",
        ),
        (
            "import { x } from \"./x\"; x();".to_owned(),
            "./x is not in the plugin's folder",
        ),
        (
            "import { x } from \"../x\"; x();".to_owned(),
            "../x is outside of the plugin's folder",
        ),
        ("const a = 1;".to_owned(), "it never calls definePlugin"),
        ("const a = ;".to_owned(), "index.ts"),
        (plugin("flux: {}"), "it listens to flux events"),
        (
            plugin("patches: [{ find: \"a\", replacement: {} }]"),
            "it patches the web code",
        ),
    ] {
        let error = refusal(&index);
        assert!(error.contains(expected), "{index}: {error}");
    }
}

#[cfg(feature = "quickjs")]
#[test]
fn a_type_import_of_a_missing_module_is_fine() {
    let index = "import { Message } from \"@vencord/discord-types\"; import definePlugin from \"@utils/types\";
        definePlugin({ name: \"A\", description: \"\", authors: [], start() { const a: Message | null = null; } });";
    let files = Files::from([("index.ts".to_owned(), index.to_owned())]);
    assert!(Bundler::default().compile(&files).unwrap().starts_with("// @name A\n"));
}

#[cfg(feature = "quickjs")]
#[test]
fn what_a_bundler_takes_is_taken() {
    let files = Files::from([
        (
            "index.ts".to_owned(),
            "import definePlugin from \"@utils/types\"; import * as DataStore from \"@api/DataStore\"; import { b } from \"./lib/b.js\";
            export const settings = { a: \"https://x/?\" + new URLSearchParams({ a: \"1\" }), b: [...new TextEncoder().encode(\"a\")] };
            const kept = JSON.parse(DataStore.get(\"k\") ?? \"{}\"); fetch(\"https://x\").then(() => kept);
            definePlugin({ name: \"A\", description: \"one\\u2028two\", authors: [], start: b });
            undefined.later;"
                .to_owned(),
        ),
        (
            "lib/b.ts".to_owned(),
            "import { settings } from \"..\"; export const b = () => settings;".to_owned(),
        ),
        ("lib/c.ts".to_owned(), "namespace Unused {}".to_owned()),
    ]);
    let bundle = Bundler::default().compile(&files).unwrap();
    assert!(bundle.contains("// @description one two\n"));
    assert!(refusal("namespace A { export const a = 1; }").contains("namespace"));
}

#[test]
fn the_stamp_follows_the_sources_only() {
    let home = Home::new("user-plugins-stamps");
    write(&home, "hello", &plugin());
    let before = stamps();
    assert_eq!(before.keys().collect::<Vec<_>>(), ["hello"]);
    write(&home, "hello/node_modules/x", &plugin());
    fs::write(home.join("plugins/hello/okcord.json"), "{}").unwrap();
    assert_eq!(stamps(), before);
    fs::write(home.join("plugins/hello/more.ts"), "").unwrap();
    assert_ne!(stamps(), before);
}

fn tar(files: &[(&str, u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, kind, data) in files {
        let mut header = [0; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        header[156] = *kind;
        out.extend(header);
        out.extend(*data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    let mut packed = vec![0x1f, 0x8b, 8, 8, 0, 0, 0, 0, 0, 3];
    packed.extend(b"repo.tar\0");
    packed.extend(miniz_oxide::deflate::compress_to_vec(&out, 6));
    packed
}

#[test]
fn an_archive_gives_the_files_that_are_asked_for() {
    let long = format!("repo-main/{}/index.ts", "a".repeat(120));
    let record = format!("path={long}\n");
    let record = format!("{} {record}", record.len() + 4);
    let bytes = tar(&[
        ("pax_global_header", b'g', b"52 comment=0\n"),
        ("repo-main/", b'5', b""),
        ("repo-main/index.ts", b'0', &[b'x'; 700]),
        ("repo-main/logo.png", b'0', b"png"),
        ("cut", b'x', record.as_bytes()),
        ("repo-main/cut", b'0', b"long"),
    ]);
    let files = unpack(&bytes, |file| file.ends_with(".ts")).unwrap();
    let names: Vec<_> = files.iter().map(|(name, data)| (name.len(), data.len())).collect();
    assert_eq!(names, [(8, 700), (129, 4)]);
    assert!(unpack(&bytes[..60], |_| true).is_err());
    assert!(unpack(b"<html>", |_| true).is_err());
}
