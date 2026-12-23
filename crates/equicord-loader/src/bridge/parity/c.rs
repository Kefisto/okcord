use super::*;
use crate::api::rest::Response;

// What plugins asked of a native while a test held the Rig's lock.
static CALLS: Mutex<Vec<(&str, Value)>> = Mutex::new(Vec::new());

macro_rules! record {
    ($($name:literal => $answer:expr),+ $(,)?) => {
        CALLS.lock().unwrap_or_else(|err| err.into_inner()).clear();
        $(plugins::natives::register($name, |args| {
            CALLS.lock().unwrap_or_else(|err| err.into_inner()).push(($name, args.clone()));
            Ok($answer)
        });)+
    };
}

fn calls(name: &str) -> Vec<Value> {
    CALLS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .filter(|(called, _)| *called == name)
        .map(|(_, args)| args.clone())
        .collect()
}

fn answer(status: u16, bytes: Vec<u8>) -> Result<Response, String> {
    Ok(Response {
        status,
        headers: BTreeMap::new(),
        text: String::from_utf8_lossy(&bytes).into_owned(),
        bytes,
    })
}

// Answers REST and fetch with what `respond` gives for a request, and keeps the requests.
fn serve(respond: impl Fn(&str, &Value) -> Option<Value> + Send + 'static) -> std::sync::Arc<Mutex<Vec<Value>>> {
    let recorded = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = recorded.clone();
    crate::api::rest::set_test_mock(Some(move |request: &Value| {
        sink.lock().unwrap().push(request.clone());
        match respond(request["path"].as_str().unwrap_or_default(), request) {
            Some(body) => answer(200, body.to_string().into_bytes()),
            None => answer(404, b"{}".to_vec()),
        }
    }));
    recorded
}

fn replaced(verdict: Option<Verdict>) -> Value {
    match verdict {
        Some(Verdict::Replace(json)) => serde_json::from_str(&json).unwrap(),
        _ => panic!("not replaced"),
    }
}

fn wait_for(rig: &mut Rig, done: impl Fn() -> bool) {
    for _ in 0..300 {
        rig.pump();
        rig.engine.fire_due_timers();
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let log = std::fs::read_dir(&rig.home).map(|entries| {
        entries
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|kind| kind == "log"))
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect::<String>()
    });
    panic!("nothing happened in time: {}", log.unwrap_or_default());
}

fn me(rig: &mut Rig) {
    let ready =
        json!({ "user": { "id": "848339671629299742", "username": "thororen", "premium_type": 0 }, "guilds": [] });
    crate::api::state::ingest("READY", &ready.to_string());
    rig.after("READY", &ready.to_string());
}

#[test]
fn usrbg_hands_phoenix_the_picture_and_a_banner_to_ask_for() {
    let mut rig = Rig::new();
    record!("setUserBanner" => Value::Bool(true));
    serve(|path, _| {
        (path == "https://usrbg.is-hardly.online/users").then(
            || json!({ "endpoint": "https://s3.example", "bucket": "usrbg", "prefix": "v2/", "users": { "1": "tag" } }),
        )
    });
    rig.builtin("USRBG");
    rig.pump();
    let event = "equicord:profile-response";
    let bare = json!({ "user": { "id": "1", "banner": null }, "user_profile": {}, "premium_type": 0 });
    let next = reply(&mut rig, event, "/users/1/profile", bare).unwrap();
    assert!(next["user"]["banner"].as_str().unwrap().starts_with("a_"));
    assert_eq!(next["premium_type"], 2);
    assert_eq!(
        calls("setUserBanner"),
        [json!(["1", "https://s3.example/usrbg/v2/1?tag"])]
    );
    let nitro = json!({ "user": { "id": "1", "banner": "own" }, "user_profile": {} });
    assert_eq!(
        reply(&mut rig, event, "/users/1/profile", nitro),
        None,
        "a Nitro banner stays"
    );
    let other = json!({ "user": { "id": "2" }, "user_profile": {} });
    assert_eq!(reply(&mut rig, event, "/users/2/profile", other), None);
    crate::api::rest::clear_test_mock();
}

#[test]
fn decor_decorates_messages_once_it_knows_their_author() {
    let mut rig = Rig::new();
    record!("setAvatarDecoration" => Value::Bool(true));
    let asked = serve(|path, _| path.contains("/api/users").then(|| json!({ "1": "a_deco" })));
    rig.builtin("Decor");
    rig.pump();
    let message = json!({ "id": "5", "channel_id": "1", "author": { "id": "1", "username": "nobody" } }).to_string();
    let _ = rig.before("MESSAGE_CREATE", &message);
    wait_for(&mut rig, || !calls("setAvatarDecoration").is_empty());
    assert_eq!(
        calls("setAvatarDecoration")[0],
        json!(["a_deco", "https://ugc.decor.fieryflames.dev/a_deco.png"])
    );
    let next = replaced(rig.before("MESSAGE_CREATE", &message));
    assert_eq!(next["author"]["avatar_decoration_data"]["asset"], "a_deco");
    let page = json!([{ "id": "6", "channel_id": "1", "content": "", "author": { "id": "1" } }]);
    let next = reply(&mut rig, "equicord:messages-response", "/channels/1/messages", page).unwrap();
    assert_eq!(next[0]["author"]["avatar_decoration_data"]["asset"], "a_deco");
    let asked = asked.lock().unwrap();
    let users: Vec<_> = asked
        .iter()
        .filter(|request| request["path"].as_str().unwrap().contains("/api/users"))
        .collect();
    assert_eq!(users.len(), 1, "one request for the same user: {users:?}");
    crate::api::rest::clear_test_mock();
}

#[test]
fn open_in_app_opens_known_links_and_follows_short_ones() {
    let mut rig = Rig::new();
    record!("openExternal" => Value::Null, "showToast" => Value::Null);
    crate::api::rest::set_test_mock(Some(|request: &Value| {
        let short = request["path"] == "https://spotify.link/abc";
        let headers = short
            .then(|| {
                (
                    "location".to_owned(),
                    "https://open.spotify.com/track/7?si=x".to_owned(),
                )
            })
            .into_iter()
            .collect();
        Ok(Response {
            status: if short { 307 } else { 200 },
            headers,
            text: String::new(),
            bytes: Vec::new(),
        })
    }));
    rig.builtin("OpenInApp");
    let mut open = |url: &str| rig.before("equicord:open-url", &json!({ "url": url }).to_string());
    assert!(matches!(open("https://example.com/"), Some(Verdict::Pass)));
    assert!(matches!(
        open("https://open.spotify.com/intl-de/album/4#x"),
        Some(Verdict::Drop)
    ));
    assert!(matches!(open("https://t.me/durov/12"), Some(Verdict::Drop)));
    assert!(matches!(open("https://spotify.link/abc"), Some(Verdict::Drop)));
    wait_for(&mut rig, || calls("openExternal").len() == 3);
    let opened: Vec<Value> = calls("openExternal").iter().map(|args| args[0].clone()).collect();
    assert_eq!(
        opened,
        [
            "spotify://album/4",
            "tg://resolve?domain=durov&post=12",
            "spotify://track/7"
        ]
    );
    settings_model::set("plugins.OpenInApp.spotify", false);
    assert!(matches!(
        rig.before("equicord:open-url", r#"{"url":"https://open.spotify.com/album/4"}"#),
        Some(Verdict::Pass)
    ));
    settings_model::remove("plugins.OpenInApp.spotify");
    crate::api::rest::clear_test_mock();
}

#[test]
fn fix_codeblock_gap_drops_one_line_break_and_keeps_markdown_working() {
    let mut rig = Rig::new();
    rig.builtin("FixCodeblockGap");
    let mut content = |text: &str| {
        let message = json!({ "id": "1", "channel_id": "1", "content": text }).to_string();
        match rig.before("MESSAGE_CREATE", &message) {
            Some(Verdict::Replace(json)) => serde_json::from_str::<Value>(&json).unwrap()["content"].clone(),
            _ => json!(text),
        }
    };
    assert_eq!(content("```js\nlet a;\n```\nafter"), "```js\nlet a;\n```after");
    assert_eq!(content("```a```\n\nafter"), "```a```\nafter");
    assert_eq!(content("```a```\n# title"), "```a```\n# title");
    assert_eq!(content("no block\n"), "no block\n");
    let page = json!([{ "id": "2", "channel_id": "1", "content": "```a```\nb", "author": { "id": "9" } }]);
    let next = reply(&mut rig, "equicord:messages-response", "/channels/1/messages", page).unwrap();
    assert_eq!(next[0]["content"], "```a```b");
}

#[test]
fn image_filename_describes_pictures_by_their_file() {
    let mut rig = Rig::new();
    rig.builtin("ImageFilename");
    let page = json!([{
        "id": "1",
        "channel_id": "1",
        "content": "",
        "author": { "id": "9" },
        "attachments": [
            { "id": "1", "filename": "cat_1.png", "url": "https://cdn.discordapp.com/attachments/1/2/cat_1.png?ex=1" },
            { "id": "2", "filename": "b.png", "url": "https://cdn.discordapp.com/attachments/1/2/b.png", "description": "a dog" },
            { "id": "3", "filename": "notes.txt", "url": "https://cdn.discordapp.com/attachments/1/2/notes.txt" },
        ],
        "embeds": [{ "type": "gifv", "url": "https://tenor.com/view/x-1", "thumbnail": { "url": "https://media.tenor.com/x.png" } }],
    }]);
    let next = reply(&mut rig, "equicord:messages-response", "/channels/1/messages", page).unwrap();
    let files = &next[0]["attachments"];
    assert_eq!(files[0]["description"], "cat_1.png");
    assert_eq!(files[1]["description"], "a dog (b.png)");
    assert!(files[2]["description"].is_null());
    assert_eq!(
        next[0]["embeds"][0]["thumbnail"]["description"],
        "https://tenor.com/view/x-1"
    );
}

#[test]
fn fake_nitro_reaches_history() {
    let mut rig = Rig::new();
    rig.builtin("FakeNitro");
    let page = json!([{ "id": "1", "channel_id": "1", "content": "[wave](https://cdn.discordapp.com/emojis/5.webp?size=48&name=wave)", "embeds": [], "author": { "id": "9" } }]);
    let next = reply(&mut rig, "equicord:messages-response", "/channels/1/messages", page).unwrap();
    assert_eq!(next[0]["content"], "<:wave:5>");
}

fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
    [&[number << 3 | 2, bytes.len() as u8], bytes].concat()
}

#[test]
fn fake_nitro_keeps_a_client_theme_on_this_computer() {
    let mut rig = Rig::new();
    let encode = |bytes: &[u8]| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
    rig.builtin("FakeNitro");
    me(&mut rig);
    let ready = json!({ "user": { "id": "848339671629299742", "premium_type": 0 }, "guilds": [{ "id": "7", "stickers": [{ "id": "9", "name": "s", "available": false }] }] });
    let next = replaced(rig.before("READY", &ready.to_string()));
    assert_eq!(next["user"]["premium_type"], 2);
    assert_eq!(next["guilds"][0]["stickers"][0]["available"], true);

    let theme = field(3, &[0x12, 2, 8, 7]);
    let dark = [8, 1];
    let settings = [vec![8, 5], field(13, &[&dark[..], &theme[..]].concat())].concat();
    let request =
        json!({ "method": "PATCH", "url": "/users/@me/settings-proto/1", "body": { "settings": encode(&settings) } });
    let next = replaced(rig.before("equicord:rest-before", &request.to_string()));
    let without = encode(&[vec![8, 5], field(13, &dark)].concat());
    assert_eq!(
        next["body"]["settings"], without,
        "the theme does not go to the account"
    );

    let event = "equicord:settings-response";
    let next = reply(
        &mut rig,
        event,
        "/users/@me/settings-proto/1",
        json!({ "settings": without }),
    )
    .unwrap();
    assert_eq!(
        next["settings"],
        encode(&settings),
        "and comes back in what Phoenix reads"
    );
    let update = json!({ "settings": { "type": 1, "proto": encode(&field(1, &[8, 1])) }, "partial": true }).to_string();
    assert!(matches!(
        rig.before("USER_SETTINGS_PROTO_UPDATE", &update),
        Some(Verdict::Pass)
    ));
}

#[test]
fn fake_nitro_asks_before_links_that_will_not_embed() {
    let mut rig = Rig::new();
    let guild = json!({
        "id": "70", "name": "g", "owner_id": "3",
        "roles": [{ "id": "70", "permissions": "3072" }],
        "members": [{ "user": { "id": "848339671629299742" }, "roles": [] }],
        "channels": [{ "id": "71", "type": 0, "guild_id": "70", "permission_overwrites": [] }],
    });
    rig.builtin("FakeNitro");
    me(&mut rig);
    crate::api::state::ingest("GUILD_CREATE", &guild.to_string());
    let _ = rig.before("GUILD_CREATE", &guild.to_string());
    let message =
        json!({ "channelId": "71", "content": "hi <a:spin:333>", "nonce": "2", "stickerIds": [] }).to_string();
    assert!(matches!(rig.before("equicord:send", &message), Some(Verdict::Drop)));
    settings_model::set("plugins.FakeNitro.disableEmbedPermissionCheck", true);
    let next = replaced(rig.before("equicord:send", &message));
    assert!(next["content"].as_str().unwrap().contains("emojis/333.gif"));
    settings_model::remove("plugins.FakeNitro.disableEmbedPermissionCheck");
}

#[test]
fn dearrow_asks_about_a_few_videos_of_a_page_at_a_time() {
    let mut rig = Rig::new();
    let asked = serve(|path, _| {
        path.contains("api/branding")
            .then(|| json!({ "titles": [{ "title": "Calm", "votes": 1 }], "thumbnails": [{ "timestamp": 1.0, "votes": 1, "original": true }] }))
    });
    rig.builtin("Dearrow");
    let page: Vec<Value> = (0..20)
        .map(|i| {
            json!({ "id": format!("{}", 100 + i), "channel_id": "1", "content": "", "author": { "id": "9" }, "embeds": [{
                "provider": { "name": "YouTube" },
                "url": format!("https://www.youtube.com/watch?v=abcdefghi{i:02}"),
                "title": "LOUD",
                "thumbnail": { "url": "https://i.ytimg.com/a.jpg" },
            }] })
        })
        .collect();
    assert_eq!(
        reply(
            &mut rig,
            "equicord:messages-response",
            "/channels/1/messages",
            json!(page)
        ),
        None
    );
    assert_eq!(asked.lock().unwrap().len(), 3);
    wait_for(&mut rig, || asked.lock().unwrap().len() == 20);
    rig.pump();
    let next = reply(
        &mut rig,
        "equicord:messages-response",
        "/channels/1/messages",
        json!(page),
    )
    .unwrap();
    assert_eq!(next[0]["embeds"][0]["title"], "Calm");
    assert_eq!(
        next[0]["embeds"][0]["thumbnail"]["url"], "https://i.ytimg.com/a.jpg",
        "the original thumbnail stays"
    );
    crate::api::rest::clear_test_mock();
}

#[test]
fn a_picked_sticker_waits_for_the_next_message() {
    let mut rig = Rig::new();
    let recorded = rig.record_rest();
    rig.builtin("StickerPaste");
    let pick = json!({ "channelId": "1", "content": "", "nonce": "2", "stickerIds": ["5"] }).to_string();
    assert!(matches!(rig.before("equicord:send", &pick), Some(Verdict::Drop)));
    let post = |channel: &str| {
        json!({ "method": "POST", "url": format!("/channels/{channel}/messages"), "body": { "content": "hi" } })
            .to_string()
    };
    let mut stickers =
        |channel: &str| replaced(rig.before("equicord:rest-before", &post(channel)))["body"]["sticker_ids"].clone();
    assert!(stickers("2").is_null(), "another channel's message goes out alone");
    assert_eq!(stickers("1"), json!(["5"]));
    assert!(stickers("1").is_null(), "the sticker is used once");
    assert!(recorded.lock().unwrap().is_empty());
    crate::api::rest::clear_test_mock();
}

#[test]
fn spotify_controls_shows_the_player_and_steers_it() {
    let mut rig = Rig::new();
    record!("setSpotifyPlayer" => Value::Bool(true), "openExternal" => Value::Null, "showToast" => Value::Null);
    let asked = serve(|path, request| match path {
        "/users/@me/connections" => Some(json!([{ "type": "steam", "id": "1" }, { "type": "spotify", "id": "acc" }])),
        "/users/@me/connections/spotify/acc/access-token" => Some(json!({ "access_token": "test" })),
        _ if path.starts_with("https://api.spotify.com/v1/me/player") => Some(if request["method"] == "GET" {
            json!({
                "device": { "id": "dev", "is_active": true, "volume_percent": 40 },
                "is_playing": true, "progress_ms": 10_000, "repeat_state": "context", "shuffle_state": false,
                "item": {
                    "id": "t1", "name": "Song", "duration_ms": 200_000,
                    "artists": [{ "id": "a1", "name": "One" }],
                    "album": { "id": "al", "name": "Album", "images": [{ "url": "https://i.scdn.co/x", "width": 1, "height": 1 }] },
                },
            })
        } else {
            json!({})
        }),
        _ => None,
    });
    rig.builtin("SpotifyControls");
    me(&mut rig);
    wait_for(&mut rig, || {
        calls("setSpotifyPlayer").iter().any(|args| args[0]["name"] == "Song")
    });
    let shown = calls("setSpotifyPlayer").pop().unwrap()[0].clone();
    assert_eq!(
        (
            shown["artist"].as_str(),
            shown["album"].as_str(),
            shown["repeating"].as_bool()
        ),
        (Some("One"), Some("Album"), Some(true))
    );
    let mut act = |action: &str| {
        rig.after("equicord:spotify-controls", &json!({ "action": action }).to_string());
        rig.pump();
    };
    act("playpause");
    act("prev");
    act("repeat");
    act("seek:0.5");
    act("song");
    let sent: Vec<String> = asked
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request["method"] != "GET")
        .map(|request| {
            assert_eq!(request["headers"]["Authorization"], "Bearer test");
            let path = request["path"].as_str().unwrap();
            format!(
                "{} {}",
                request["method"].as_str().unwrap(),
                path.rsplit('/').next().unwrap()
            )
        })
        .collect();
    assert_eq!(
        sent,
        [
            "PUT pause?device_id=dev",
            "PUT seek?position_ms=0&device_id=dev",
            "PUT repeat?state=track&device_id=dev",
            "PUT seek?position_ms=100000&device_id=dev",
        ]
    );
    assert_eq!(calls("openExternal"), [json!(["https://open.spotify.com/track/t1"])]);
    crate::api::rest::clear_test_mock();
}

#[test]
fn oneko_walks_to_the_pointer_and_then_sits_down() {
    let mut rig = Rig::new();
    let script = BUILTIN
        .iter()
        .find(|(_, code)| code.starts_with("// @name oneko\n"))
        .expect("oneko is bundled")
        .1;
    assert!(script.contains("scratchWallN"));
    rig.builtin("oneko");
    assert!(settings_model::get_or("plugins.oneko.enabled", false));
    rig.builtin("CursorBuddy");
    assert!(
        settings_model::get_or("plugins.oneko.enabled", false),
        "CursorBuddy leaves oneko's settings alone"
    );
}

#[test]
fn petpet_puts_a_gif_into_the_message_box() {
    let mut rig = Rig::new();
    record!("attachFiles" => Value::Bool(true));
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([200, 10, 10, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    crate::api::rest::set_test_mock(Some(move |_: &Value| answer(200, png.clone())));
    rig.builtin("PetPet");
    let command =
        json!({ "channelId": "1", "content": "/petpet resolution:16 url:https://example.com/a.png", "nonce": "2" })
            .to_string();
    assert!(matches!(rig.before("equicord:send", &command), Some(Verdict::Drop)));
    wait_for(&mut rig, || !calls("attachFiles").is_empty());
    let file = &calls("attachFiles")[0][0][0];
    assert_eq!(file[0], "petpet.gif");
    let gif = b64_decode(file[1].as_str().unwrap());
    let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(gif)).unwrap();
    let frames = image::AnimationDecoder::into_frames(decoder).collect_frames().unwrap();
    assert_eq!((frames.len(), frames[0].buffer().dimensions()), (10, (16, 16)));
    crate::api::rest::clear_test_mock();
}

#[test]
fn embed_scripts_go_in_with_their_plugins_and_out_again() {
    let mut rig = Rig::new();
    record!("setEmbedScript" => Value::Bool(true));
    settings_model::put("plugins.FixSpotifyEmbeds.volume", json!(25));
    settings_model::set("plugins.BetterYouTubeEmbeds.blockAds", false);
    rig.builtin("FixSpotifyEmbeds");
    rig.builtin("BetterYouTubeEmbeds");
    let set = calls("setEmbedScript");
    assert!(set[0][1].as_str().unwrap().contains("this.volume = 0.25;"));
    assert_eq!(set[1], json!(["BetterYouTubeEmbeds.ads", null]));
    let recover = set[2][1].as_str().unwrap();
    assert!(recover.contains(r"/^https:\/\/www\.youtube(?:-nocookie)?\.com\/embed\//"));
    assert!(recover.contains("PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED"));
    rig.disable("FixSpotifyEmbeds");
    assert_eq!(
        calls("setEmbedScript").pop().unwrap(),
        json!(["FixSpotifyEmbeds", null])
    );
    settings_model::remove("plugins.FixSpotifyEmbeds.volume");
    settings_model::remove("plugins.BetterYouTubeEmbeds.blockAds");
}

#[test]
fn shiki_themes_colour_phoenixs_code_tokens() {
    let mut rig = Rig::new();
    serve(|path, _| {
        path.ends_with("/dark-plus.json").then(|| {
            json!({
                "colors": { "editor.background": "#101010", "editor.foreground": "#d4d4d4" },
                "tokenColors": [
                    { "scope": "keyword", "settings": { "foreground": "#111111" } },
                    { "scope": ["keyword.control", "string"], "settings": { "foreground": "#222222" } },
                    { "scope": "entity.name.function", "settings": { "foreground": "#333333" } },
                ],
            })
        })
    });
    settings_model::put("plugins.ShikiCodeblocks.bgOpacity", json!(50));
    rig.builtin("ShikiCodeblocks");
    wait_for(&mut rig, || {
        crate::api::styles::active_css(false).contains("--text-code-keyword")
    });
    let tokens: BTreeMap<String, u32> = crate::api::styles::active_palette_for_mode(false)
        .tokens
        .into_iter()
        .collect();
    assert_eq!(tokens["text-code-keyword"], 0x2222_22ff);
    assert_eq!(tokens["text-code-operator"], 0x1111_11ff);
    assert_eq!(tokens["text-code-title"], 0x3333_33ff);
    assert_eq!(
        tokens["text-code-comment"], 0xd4d4_d4ff,
        "a scope the theme lacks is plain text"
    );
    assert_eq!(
        tokens["background-code"] & 0xff,
        0x80,
        "{:x}",
        tokens["background-code"]
    );
    settings_model::remove("plugins.ShikiCodeblocks.bgOpacity");
    crate::api::rest::clear_test_mock();
}

#[test]
fn image_zoom_wheel_changes_the_lens_only_while_it_shows() {
    static SHOWN: AtomicBool = AtomicBool::new(false);
    let mut rig = Rig::new();
    record!("setImageLens" => Value::Null);
    plugins::natives::register("imageLensShown", |_| Ok(Value::Bool(SHOWN.load(Ordering::Relaxed))));
    settings_model::set("plugins.ImageZoom.saveZoomValues", false);
    rig.builtin("ImageZoom");
    let lens = || calls("setImageLens").pop().unwrap()[0].clone();
    assert_eq!(
        (lens()["zoom"].as_f64(), lens()["size"].as_f64()),
        (Some(2.0), Some(100.0))
    );
    let up = r#"{"deltaX":0,"deltaY":-1,"deltaMode":1,"shift":false}"#;
    rig.after("equicord:wheel", up);
    assert_eq!(lens()["zoom"], 2.0);
    SHOWN.store(true, Ordering::Relaxed);
    rig.after("equicord:wheel", up);
    assert_eq!(lens()["zoom"], 2.5);
    rig.after(
        "equicord:wheel",
        r#"{"deltaX":0,"deltaY":-1,"deltaMode":1,"shift":true}"#,
    );
    assert_eq!(lens()["size"], 150.0);
    rig.after("equicord:mouseup", r#"{"button":0}"#);
    assert_eq!(
        (lens()["zoom"].as_f64(), lens()["size"].as_f64()),
        (Some(2.0), Some(100.0))
    );
    rig.disable("ImageZoom");
    assert!(lens().is_null());
    settings_model::remove("plugins.ImageZoom.saveZoomValues");
}

#[test]
fn a_form_is_sent_as_multipart_with_its_files() {
    let mut rig = Rig::new();
    let recorded = rig.record_rest();
    rig.load(
        "TestForm",
        r#"equicord.definePlugin({ start() {
            void equicord.RestAPI.post({ url: "/guilds/1/stickers", form: [
                { name: "name", value: "é" },
                { name: "file", value: new Uint8Array([0, 255]), filename: "a\".png", type: "image/png" },
            ] });
        } });"#,
    );
    let form = b64_decode(recorded.lock().unwrap()[0]["form"].as_str().unwrap());
    let boundary = "--EquicordFormBoundary7MA4YWxkTrZu0gW";
    let expected = [
        format!("{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\né\r\n").as_bytes(),
        format!("{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a_.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes(),
        &[0, 255],
        format!("\r\n{boundary}--\r\n").as_bytes(),
    ]
    .concat();
    assert_eq!(form, expected);
    crate::api::rest::clear_test_mock();
}

#[test]
fn voice_messages_opens_its_recorder_from_the_attach_menu() {
    let mut rig = Rig::new();
    record!("voiceRecorder" => Value::Null);
    let opened = &crate::components::plugin_modal::OPENED;
    opened.lock().unwrap_or_else(|err| err.into_inner()).clear();
    rig.builtin("VoiceMessages");
    rig.click(
        "context_menu",
        "VoiceMessages",
        "vc-send-vmsg",
        json!({ "channelId": "1" }),
    );
    let opened = opened.lock().unwrap_or_else(|err| err.into_inner());
    assert_valid_ui_node(&opened[0], "VoiceMessages");
    assert_eq!(opened[0]["children"][0]["children"][0]["label"], "Start recording");
    assert_eq!(
        calls("voiceRecorder"),
        [json!(["cancel"])],
        "no modal in a test, so nothing is left running"
    );
}

#[test]
fn hidden_media_stays_hidden_when_history_loads_again() {
    use crate::plugin_api::extensions::visible_for_slot;
    use crate::plugin_api::message_accessories::{POPOVER, resolve_nodes};
    let mut rig = Rig::new();
    rig.builtin("HideMedia");
    rig.pump();
    let message = json!({
        "id": "51",
        "channel_id": "10",
        "content": "look",
        "author": { "id": "9" },
        "attachments": [{ "id": "1", "filename": "a.png", "url": "https://cdn.discordapp.com/attachments/1/2/a.png" }],
        "embeds": [],
    });
    let event = "equicord:messages-response";
    let page = json!([message]);
    assert_eq!(reply(&mut rig, event, "/channels/10/messages", page.clone()), None);
    crate::api::state::ingest("MESSAGE_CREATE", &message.to_string());
    resolve_nodes(POPOVER, 10, 51, visible_for_slot(POPOVER));
    rig.pump();
    rig.click(
        POPOVER,
        "HideMedia",
        "HideMedia",
        json!({ "channelId": "10", "messageId": "51" }),
    );
    let next = reply(&mut rig, event, "/channels/10/messages", page).unwrap();
    assert_eq!(next[0]["attachments"], json!([]));
    assert_eq!(next[0]["content"], "look");
    crate::api::state::reset();
}

#[test]
fn spotify_share_commands_ask_spotify_when_the_status_does_not_say_it() {
    let mut rig = Rig::new();
    let asked = serve(|path, _| match path {
        "/users/@me/connections" => Some(json!([{ "type": "spotify", "id": "acc" }])),
        "/users/@me/connections/spotify/acc/access-token" => Some(json!({ "access_token": "test" })),
        "https://api.spotify.com/v1/me/player" => Some(json!({
            "device": { "is_active": true },
            "item": { "id": "t1", "name": "Song", "artists": [{ "id": "a1", "name": "One" }], "album": { "id": "al", "name": "Album" } },
        })),
        "/channels/1/messages" => Some(json!({})),
        _ => None,
    });
    let posted = |asked: &Mutex<Vec<Value>>| -> Vec<Value> {
        let asked = asked.lock().unwrap();
        asked
            .iter()
            .filter(|request| request["method"] == "POST")
            .map(|request| request["body"].clone())
            .collect()
    };
    rig.builtin("SpotifyShareCommands");
    me(&mut rig);
    for (command, link) in [
        ("/track look", "look https://open.spotify.com/track/t1"),
        ("/album", "https://open.spotify.com/album/al"),
        ("/artist", "https://open.spotify.com/artist/a1"),
    ] {
        asked.lock().unwrap().clear();
        let message = json!({
            "channelId": "1", "content": command, "nonce": "2",
            "messageReference": { "channel_id": "1", "message_id": "9" },
            "allowedMentions": { "parse": ["users"], "replied_user": false },
        });
        assert!(matches!(
            rig.before("equicord:send", &message.to_string()),
            Some(Verdict::Drop)
        ));
        wait_for(&mut rig, || !posted(&asked).is_empty());
        assert_eq!(
            posted(&asked),
            [json!({
                "content": link, "message_reference": { "channel_id": "1", "message_id": "9" },
                "allowed_mentions": { "parse": ["users"], "replied_user": false },
            })]
        );
    }
    let status = json!({ "user": { "id": "848339671629299742" }, "status": "online", "activities": [{
        "type": 2, "name": "Spotify", "sync_id": "t2", "metadata": { "album_id": "b2", "artist_ids": ["c2"] },
    }] });
    rig.after("PRESENCE_UPDATE", &status.to_string());
    asked.lock().unwrap().clear();
    assert_eq!(rig.send("/album"), "https://open.spotify.com/album/b2");
    assert!(asked.lock().unwrap().is_empty(), "the status already said it");
    crate::api::rest::clear_test_mock();
}

#[test]
fn auto_dnd_goes_by_the_running_games_once_phoenix_tells_them() {
    let mut rig = Rig::new();
    let rest = rig.record_rest();
    settings_model::put("plugins.AutoDNDWhilePlaying.statusToSet", json!("dnd"));
    rig.builtin("AutoDNDWhilePlaying");
    let online = "WgoKCAoGb25saW5l";
    let log_in = |rig: &mut Rig| {
        crate::plugin_api::user_settings::ingest("READY", &json!({ "user_settings_proto": online }));
        let ready = r#"{"user":{"id":"848339671629299742"},"sessions":[{"status":"online","activities":[]}]}"#;
        rig.after("READY", ready);
        rig.pump();
    };
    // A game that already runs when Discord starts waits for the login.
    rig.after("equicord:running-games", r#"{ "count": 1 }"#);
    rig.pump();
    assert!(rest.lock().unwrap().is_empty());
    log_in(&mut rig);
    assert_eq!(rest.lock().unwrap().drain(..).count(), 1);
    rig.after("equicord:running-games", r#"{ "count": 0 }"#);
    rig.pump();
    rest.lock().unwrap().clear();
    let mut games = |count: usize| {
        rig.after("equicord:running-games", &json!({ "count": count }).to_string());
        // Activity sharing is off, so the status names no game. That must not end the game.
        let status = json!({ "user": { "id": "848339671629299742" }, "status": "online", "activities": [] });
        rig.after("PRESENCE_UPDATE", &status.to_string());
        rig.pump();
        let rest = rest.lock().unwrap();
        rest.iter()
            .map(|request| request["body"]["settings"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    let dnd = "WgcKBQoDZG5k";
    assert!(games(0).is_empty());
    assert_eq!(games(1), [dnd]);
    assert_eq!(games(2), [dnd]);
    assert_eq!(games(0), [dnd, online]);
    crate::api::rest::clear_test_mock();
}

#[test]
fn a_voice_message_answers_the_message_a_reply_was_started_for() {
    let mut rig = Rig::new();
    plugins::natives::register("setExperiment", |args| {
        CALLS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(("setExperiment", args.clone()));
        Ok(Value::Bool(true))
    });
    CALLS.lock().unwrap_or_else(|err| err.into_inner()).clear();
    plugins::natives::register("voiceRecorder", |args| {
        Ok(match args[0].as_str() {
            Some("result") => json!({ "audio": "T2dnUw==", "waveform": "AAEC", "duration": 1.5 }),
            Some("elapsed") => json!(0),
            _ => Value::Null,
        })
    });
    static ANSWERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    plugins::natives::register("startedReply", |args| {
        assert_eq!(args[0], "1");
        let answered = ANSWERED.fetch_or(args[1] == true, std::sync::atomic::Ordering::Relaxed);
        Ok(if answered {
            Value::Null
        } else {
            json!({ "messageId": "9", "guildId": "2", "mention": false })
        })
    });
    let asked = serve(|path, _| match path {
        "/channels/1/attachments" => Some(json!({ "attachments": [{
            "id": 0, "upload_filename": "made/up/voice-message.ogg",
            "upload_url": "https://discord-attachments-uploads-prd.storage.googleapis.com/made/up",
        }] })),
        _ => Some(json!({})),
    });
    rig.with_modals("VoiceMessages");
    let experiment = "2026-09-desktop-voice-message-recording";
    assert_eq!(calls("setExperiment"), [json!([experiment, 1])]);
    let sent = |rig: &mut Rig| {
        asked.lock().unwrap().clear();
        rig.click(
            "context_menu",
            "VoiceMessages",
            "vc-send-vmsg",
            json!({ "channelId": "1" }),
        );
        rig.modal("record", None);
        rig.modal("record", None);
        let ready = rig.home.join("plugins-data").join("VoiceMessages.json");
        wait_for(rig, || {
            std::fs::read_to_string(&ready).is_ok_and(|text| text.contains("Length 0:01"))
        });
        rig.modal("send", None);
        let message = || {
            let asked = asked.lock().unwrap();
            asked
                .iter()
                .find(|request| request["path"] == "/channels/1/messages")
                .map(|request| request["body"].clone())
        };
        wait_for(rig, || message().is_some());
        message().unwrap()
    };
    let answered = sent(&mut rig);
    assert_eq!(
        (&answered["flags"], &answered["attachments"][0]["waveform"]),
        (&json!(8192), &json!("AAEC"))
    );
    assert_eq!(
        answered["message_reference"],
        json!({ "channel_id": "1", "message_id": "9", "guild_id": "2" })
    );
    assert_eq!(answered["allowed_mentions"]["replied_user"], false);
    assert_eq!(
        sent(&mut rig)["message_reference"],
        Value::Null,
        "one reply is answered once"
    );
    rig.disable("VoiceMessages");
    assert_eq!(calls("setExperiment").pop(), Some(json!([experiment, null])));
    crate::api::rest::clear_test_mock();
}

#[test]
fn the_tenor_command_shows_gifs_and_sends_the_picked_one() {
    let mut rig = Rig::new();
    settings_model::put("plugins.GifProviderSwitcher.provider", json!("tenor"));
    let asked = serve(|path, _| {
        if path.starts_with("https://api.tenor.com/v1/search") {
            let media = |name: &str| json!({ "url": format!("https://media.tenor.com/{name}"), "dims": [200, 100], "preview": "" });
            return Some(json!({ "results": [{
                "id": "1", "title": "cat", "url": "https://tenor.com/view/cat-1", "itemurl": "https://tenor.com/view/cat-1",
                "media": [{ "gif": media("cat.gif"), "tinygif": media("cat-tiny.gif"), "mp4": media("cat.mp4"), "webm": media("cat.webm") }],
            }] }));
        }
        (path == "/channels/1/messages" || path.starts_with("https://api.tenor.com")).then(|| json!({}))
    });
    rig.with_modals("GifProviderSwitcher");
    let command = json!({
        "channelId": "1", "content": "/tenor two cats", "nonce": "2",
        "messageReference": { "channel_id": "1", "message_id": "9" },
        "allowedMentions": { "parse": ["users"], "replied_user": false },
    });
    assert!(matches!(
        rig.before("equicord:send", &command.to_string()),
        Some(Verdict::Drop)
    ));
    let shown = rig.home.join("plugins-data").join("GifProviderSwitcher.json");
    wait_for(&mut rig, || {
        std::fs::read_to_string(&shown).is_ok_and(|text| text.contains("media.tenor.com"))
    });
    let modal = rig.storage("GifProviderSwitcher")["modal"].clone();
    assert_eq!(modal["title"], "two cats");
    assert_valid_ui_node(&modal["body"], "GifProviderSwitcher");
    assert!(
        asked.lock().unwrap()[0]["path"].as_str().unwrap().contains("two+cats"),
        "{:?}",
        asked.lock().unwrap()[0]
    );
    rig.modal("pick:0", None);
    let sent = || {
        let asked = asked.lock().unwrap();
        asked
            .iter()
            .find(|request| request["method"] == "POST")
            .map(|request| request["body"].clone())
    };
    wait_for(&mut rig, || sent().is_some());
    let sent = sent().unwrap();
    assert!(sent["content"].as_str().unwrap().contains("tenor.com"), "{sent}");
    assert_eq!(sent["message_reference"]["message_id"], "9");
    assert_eq!(sent["allowed_mentions"]["replied_user"], false);
    settings_model::put("plugins.GifProviderSwitcher.provider", Value::Null);
    crate::api::rest::clear_test_mock();
}

#[test]
fn the_call_timer_goes_into_the_voice_panel_where_it_can() {
    static PANEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
    let mut rig = Rig::new();
    crate::api::state::reset();
    CALLS.lock().unwrap_or_else(|err| err.into_inner()).clear();
    plugins::natives::register("setVoicePanelPrefix", |args| {
        CALLS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push(("setVoicePanelPrefix", args.clone()));
        Ok(Value::Bool(PANEL.load(std::sync::atomic::Ordering::Relaxed)))
    });
    me(&mut rig);
    rig.builtin("CallTimer");
    let mut voice = |channel: Value| {
        let state = json!({ "user_id": "848339671629299742", "channel_id": channel }).to_string();
        crate::api::state::ingest("VOICE_STATE_UPDATE", &state);
        rig.after("VOICE_STATE_UPDATE", &state);
        rig.pump();
        calls("setVoicePanelPrefix").pop()
    };
    assert_eq!(voice(json!("88")), Some(json!(["00:00"])));
    let beside_mute = crate::plugin_api::extensions::visible_for_slot("user_area");
    assert!(beside_mute.iter().all(|entry| entry.owner != "CallTimer"));
    assert_eq!(voice(Value::Null), Some(json!([null])));
    PANEL.store(false, std::sync::atomic::Ordering::Relaxed);
    crate::api::state::reset();
}

#[test]
fn an_activity_you_had_can_be_ignored_from_the_settings() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    me(&mut rig);
    rig.builtin("IgnoreActivities");
    let sent = |rig: &mut Rig| {
        let activity = json!({ "name": "Chess", "type": 0, "application_id": "832012774040141894", "flags": 256 });
        let frame =
            json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "online", "activities": [activity] } });
        match rig.before("equicord:out:PRESENCE_UPDATE", &frame.to_string()) {
            Some(Verdict::Replace(out)) => serde_json::from_str::<Value>(&out).unwrap()["d"]["activities"].clone(),
            _ => frame["d"]["activities"].clone(),
        }
        .as_array()
        .unwrap()
        .len()
    };
    assert_eq!(sent(&mut rig), 1);
    for (action, left) in [("ignore:832012774040141894", 0), ("unignore:832012774040141894", 1)] {
        let shown = rig.render_ui("IgnoreActivities", "idsList").unwrap();
        assert_valid_ui_node(&shown, "IgnoreActivities");
        assert!(shown.to_string().contains(&format!("\"{action}\"")), "{shown}");
        rig.ui_action("IgnoreActivities", "idsList", action, None);
        assert_eq!(sent(&mut rig), left, "{action}");
    }
    crate::api::gateway::drain_queued_sends();
    crate::api::state::reset();
}
