use std::time::SystemTime;

use super::*;

use crate::plugin_api::extensions::visible_for_slot;
use crate::plugin_api::message_accessories::{POPOVER, resolve_nodes};

const SELF: &str = "848339671629299742";

type Requests = Arc<Mutex<Vec<Value>>>;

/// Answers every request with what `answer` makes of its method and path, and keeps them all.
fn answer(answer: impl Fn(&str, &str) -> Value + Send + 'static) -> Requests {
    let requests = Requests::default();
    let sink = requests.clone();
    crate::api::rest::set_test_mock(Some(move |request: &Value| {
        sink.lock().unwrap().push(request.clone());
        let text = answer(
            request["method"].as_str().unwrap_or("GET"),
            request["path"].as_str().unwrap_or_default(),
        )
        .to_string();
        Ok(crate::api::rest::Response {
            status: 200,
            headers: BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    requests
}

fn last(requests: &Requests, method: &str) -> Value {
    let requests = requests.lock().unwrap();
    let found = requests.iter().rev().find(|request| request["method"] == method);
    found.unwrap_or_else(|| panic!("no {method} in {requests:?}")).clone()
}

/// A body goes out as an object or as its text.
fn body_of(request: &Value) -> Value {
    match request["body"].as_str() {
        Some(text) => serde_json::from_str(text).unwrap(),
        None => request["body"].clone(),
    }
}

impl Rig {
    /// A modal needs a window, so the plugin gets one that keeps its content in the storage.
    pub(super) fn with_modals(&mut self, name: &str) {
        let (_, code) = BUILTIN
            .iter()
            .find(|(_, code)| code.starts_with(&format!("// @name {name}\n")))
            .unwrap();
        settings_model::set(&format!("plugins.{name}.enabled"), true);
        let stub = r#"
            })({
                ...equicord,
                ui: {
                    ...equicord.ui,
                    modals: {
                        ...equicord.ui.modals,
                        open(options) {
                            const show = () => equicord.storage.set("modal", { title: options.title, body: options.body, footer: options.footer });
                            globalThis.testModal = options;
                            show();
                            return {
                                id: 1,
                                native: true,
                                update(next) { Object.assign(options, next); show(); return true; },
                                close() { equicord.storage.set("modal", null); options.onClose?.(); return true; },
                            };
                        },
                    },
                },
            });
            equicord.gateway.on("TEST_MODAL", ({ action, value }) => globalThis.testModal.onAction(action, value));
        "#;
        self.load(name, &["((equicord) => {\n", code, stub].concat());
        self.pump();
    }

    pub(super) fn modal(&mut self, action: &str, value: Option<&str>) {
        self.after("TEST_MODAL", &json!({ "action": action, "value": value }).to_string());
        self.pump();
    }

    /// What asking for the hover buttons of a message does.
    fn hover(&mut self, channel: u64, message: u64) {
        resolve_nodes(POPOVER, channel, message, visible_for_slot(POPOVER));
        self.pump();
    }
}

fn log_in() {
    crate::api::state::reset();
    crate::api::state::ingest(
        "USER_UPDATE",
        &json!({ "id": SELF, "username": "thororen" }).to_string(),
    );
}

#[test]
fn review_db_logs_in_and_writes_votes_on_and_deletes_reviews() {
    let mut rig = Rig::new();
    log_in();
    let requests = answer(|method, path| match (method, path) {
        ("GET", path) if path.starts_with("/oauth2/authorize") => {
            json!({ "application": { "id": "915703782174752809", "name": "ReviewDB" } })
        }
        ("POST", path) if path.starts_with("/oauth2/authorize") => {
            json!({ "location": "https://manti.vendicated.dev/api/reviewdb/auth?code=abc" })
        }
        ("GET", path) if path.contains("/reviewdb/auth") => json!({ "token": "secret" }),
        ("GET", path) if path.contains("/reviews/votes") => json!({ "votes": [{ "reviewID": 7, "isUpvote": true }] }),
        ("GET", path) if path.contains("/reviews?") => json!({
            "reviewCount": 2,
            "reviews": [
                { "id": 7, "comment": "A kind person", "score": 3, "timestamp": 1, "sender": { "discordID": "1", "username": "nobody" } },
                { "id": 8, "comment": "Mine", "score": 0, "timestamp": 1, "sender": { "discordID": SELF, "username": "thororen" } },
            ],
        }),
        _ => json!({ "message": "Done" }),
    });
    rig.with_modals("ReviewDB");
    let open = json!({ "slot": "profile_collection", "owner": "ReviewDB", "action": "1" }).to_string();
    rig.after("equicord:extension-click", &open);
    rig.pump();
    let modal = rig.storage("ReviewDB")["modal"].to_string();
    assert!(
        modal.contains("A kind person") && modal.contains("Authorize with ReviewDB"),
        "{modal}"
    );
    rig.modal("authorize", None);
    let modal = rig.storage("ReviewDB")["modal"].to_string();
    assert!(
        modal.contains("ReviewDB wants to access your Discord account."),
        "{modal}"
    );
    rig.modal("authorize", None);
    let modal = rig.storage("ReviewDB")["modal"].to_string();
    assert!(modal.contains("Update review for"), "{modal}");
    assert!(!modal.contains("secret"));

    rig.modal("comment", Some("  Still kind  "));
    rig.modal("send", None);
    let sent = last(&requests, "PUT");
    assert!(
        sent["path"]
            .as_str()
            .unwrap()
            .ends_with("/api/reviewdb/users/1/reviews")
    );
    assert_eq!(sent["headers"]["Authorization"], "secret");
    assert_eq!(body_of(&sent)["comment"], "Still kind");

    // The vote on review 7 is taken back, and the other direction is a vote of its own.
    rig.modal("up:7", None);
    assert!(
        last(&requests, "DELETE")["path"]
            .as_str()
            .unwrap()
            .ends_with("/reviews/7/vote")
    );
    rig.modal("down:7", None);
    assert_eq!(body_of(&last(&requests, "POST")), json!({ "isUpvote": false }));

    rig.modal("delete:8", None);
    assert!(last(&requests, "DELETE")["path"].as_str().unwrap().ends_with("/vote"));
    rig.modal("yes", None);
    assert_eq!(body_of(&last(&requests, "DELETE")), json!({ "reviewid": 8 }));
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

#[test]
fn edit_users_changes_messages_history_and_profiles_and_tells_the_picture_hooks() {
    static AVATARS: Mutex<Vec<Value>> = Mutex::new(Vec::new());
    AVATARS.lock().unwrap().clear();
    let mut rig = Rig::new();
    plugins::natives::register("setUserAvatar", |args| {
        AVATARS.lock().unwrap().push(json!([args[0], args[1]]));
        Ok(Value::Null)
    });
    settings_model::put(
        "plugins.EditUsers.users",
        json!({ "1": {
            "username": "Somebody", "pronouns": "any", "avatarUrl": "https://example.com/a.png", "tag": "BOT",
            "nameplate": { "skuId": "1300000000000000001", "asset": "nameplates/fox/", "palette": "berry" },
        } }),
    );
    rig.builtin("EditUsers");
    assert_eq!(*AVATARS.lock().unwrap(), [json!(["1", "https://example.com/a.png"])]);

    let author = json!({ "id": "1", "username": "nobody", "avatar": "ab" });
    let message = json!({ "id": "5", "channel_id": "2", "content": "hi", "author": author, "member": { "nick": "Nick", "avatar": "cd" } });
    let Some(Verdict::Replace(live)) = rig.before("MESSAGE_CREATE", &message.to_string()) else {
        panic!("the message was not changed");
    };
    let live: Value = serde_json::from_str(&live).unwrap();
    assert_eq!(live["author"]["global_name"], "Somebody");
    assert_eq!(live["author"]["bot"], true);
    assert_eq!(live["author"]["collectibles"]["nameplate"]["palette"], "berry");
    assert_eq!(live["member"], json!({ "nick": "Somebody", "avatar": null }));
    let url = "/channels/2/messages?limit=50";
    let page = super::reply(&mut rig, "equicord:messages-response", url, json!([message])).unwrap();
    assert_eq!(page[0]["author"]["global_name"], "Somebody");

    let profile = json!({ "user": author, "user_profile": { "pronouns": "" } });
    let profile = super::reply(&mut rig, "equicord:profile-response", "/users/1/profile", profile).unwrap();
    assert_eq!(profile["user_profile"]["pronouns"], "any");
    assert_eq!(
        profile["user_profile"]["collectibles"][0]["sku_id"],
        "1300000000000000001"
    );

    let other = json!({ "id": "6", "channel_id": "2", "content": "hi", "author": { "id": "3", "username": "x" } });
    assert!(matches!(
        rig.before("MESSAGE_CREATE", &other.to_string()),
        Some(Verdict::Pass)
    ));
    rig.disable("EditUsers");
    rig.pump();
    assert_eq!(AVATARS.lock().unwrap().last(), Some(&json!(["1", null])));
    settings_model::put("plugins.EditUsers.users", json!({}));
}

#[test]
fn edit_users_opens_every_tab_and_saves() {
    let mut rig = Rig::new();
    let requests = answer(
        |_, _| json!({ "name": "Fox", "items": [{ "type": 0, "sku_id": "1300000000000000001", "asset": "a_fox" }] }),
    );
    settings_model::put("plugins.EditUsers.users", json!({}));
    rig.with_modals("EditUsers");
    let menu =
        json!({ "navId": "user-context", "navIds": ["user-context"], "userId": "1", "children": [] }).to_string();
    let _ = rig.before("equicord:context-menu-patch", &menu);
    rig.click(
        "context_menu",
        "EditUsers",
        "vc-edit-user",
        json!({ "target": "user-context", "userId": "1" }),
    );
    rig.modal("username", Some("Somebody"));
    for (tab, shown) in [
        ("avatar", "Avatar Image"),
        ("banner", "Banner Colour"),
        ("profile", "Copy From a User"),
    ] {
        rig.modal(&format!("tab:{tab}"), None);
        let modal = rig.storage("EditUsers")["modal"].to_string();
        assert!(modal.contains(shown), "{modal}");
    }
    rig.modal(
        "shopLink",
        Some("https://discord.com/shop#itemSkuId=1300000000000000001"),
    );
    rig.modal("applyShop", None);
    assert!(
        last(&requests, "GET")["path"]
            .as_str()
            .unwrap()
            .starts_with("/collectibles-products/1300000000000000001")
    );
    rig.modal("save", None);
    let saved = settings_model::value("plugins.EditUsers.users").unwrap();
    assert_eq!(saved["1"]["username"], "Somebody");
    assert_eq!(saved["1"]["decoration"]["asset"], "a_fox");
    settings_model::put("plugins.EditUsers.users", json!({}));
    crate::api::rest::clear_test_mock();
}

#[test]
fn unknown_mentions_and_replies_load_once_their_message_is_hovered() {
    const CHANNEL: u64 = 234567890123456789;
    const MESSAGE: u64 = 123456789012345678;
    let mut rig = Rig::new();
    crate::api::state::reset();
    let requests = answer(|_, path| {
        if path.starts_with("/users/") {
            json!({ "id": "777777777777777777", "username": "nobody" })
        } else {
            json!([{ "id": "111111111111111111", "channel_id": CHANNEL.to_string(), "content": "another one" }])
        }
    });
    rig.builtin("ValidUser");
    rig.builtin("ValidReply");
    let message = json!({
        "id": MESSAGE.to_string(),
        "channel_id": CHANNEL.to_string(),
        "content": "<@777777777777777777>",
        "author": { "id": "1", "username": "nobody" },
        "mentions": [],
        "message_reference": { "channel_id": CHANNEL.to_string(), "message_id": "100000000000000099" },
    });
    crate::api::state::ingest("MESSAGE_CREATE", &message.to_string());
    let url = format!("/channels/{CHANNEL}/messages?limit=50");
    super::reply(&mut rig, "equicord:messages-response", &url, json!([message]));
    rig.pump();
    assert!(requests.lock().unwrap().is_empty());

    rig.hover(CHANNEL, MESSAGE);
    assert_eq!(requests.lock().unwrap().len(), 2);
    let known = crate::api::state::query("message", &CHANNEL.to_string(), &MESSAGE.to_string());
    assert_eq!(known["mentions"][0]["username"], "nobody");
    // Discord answered with a neighbour, so the message the reply points at is gone.
    assert_eq!(known.get("referenced_message"), Some(&Value::Null));
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

fn google(_: &str, path: &str) -> Value {
    if path.starts_with("https://translate.googleapis.com/") {
        json!({ "sentences": [{ "trans": "Hola" }], "src": "en" })
    } else {
        json!({})
    }
}

#[test]
fn auto_translate_keeps_the_reply_and_the_files_of_a_send() {
    let mut rig = Rig::new();
    let requests = answer(google);
    settings_model::put("plugins.Translate.dismissedAutoTranslateAlert", json!(true));
    settings_model::set("plugins.Translate.autoTranslate", true);
    rig.builtin("Translate");
    let reference = json!({ "channel_id": "77", "message_id": "5" });
    let send =
        json!({ "channelId": "77", "content": "Hello", "nonce": "1", "messageReference": reference }).to_string();
    assert!(!matches!(rig.before("equicord:send", &send), Some(Verdict::Drop)));
    let body = json!({
        "content": "Hello", "nonce": "1", "message_reference": reference, "allowed_mentions": { "replied_user": false },
    });
    let post = json!({ "method": "POST", "url": "/channels/77/messages", "body": body }).to_string();
    assert!(matches!(rig.before("equicord:rest-before", &post), Some(Verdict::Drop)));
    rig.pump();
    let sent = last(&requests, "POST");
    assert_eq!(sent["body"]["content"], "Hola");
    assert_eq!(sent["body"]["message_reference"], reference);
    assert_eq!(sent["body"]["allowed_mentions"]["replied_user"], false);
    settings_model::set("plugins.Translate.autoTranslate", false);
    settings_model::put("plugins.Translate.dismissedAutoTranslateAlert", json!(false));
    crate::api::rest::clear_test_mock();
}

#[test]
fn a_date_and_time_picked_for_a_timestamp_end_up_in_it() {
    let mut rig = Rig::new();
    rig.with_modals("SendTimestamps");
    rig.click("chat_button", "SendTimestamps", "send-timestamp", json!({}));
    let raw = |rig: &Rig| {
        fn code(node: &Value) -> Option<&str> {
            if node["type"] == "code" {
                return node["text"].as_str();
            }
            node["children"].as_array()?.iter().find_map(code)
        }
        let modal = rig.storage("SendTimestamps")["modal"].clone();
        code(&modal["body"]).unwrap().to_owned()
    };
    for (action, value) in [
        ("month:12", None),
        ("day:15", None),
        ("hours", Some("12")),
        ("minutes", Some("30")),
        ("format:R", None),
    ] {
        rig.modal(action, value);
    }
    let picked = raw(&rig);
    let seconds: i64 = picked
        .strip_prefix("<t:")
        .and_then(|rest| rest.strip_suffix(":R>"))
        .and_then(|seconds| seconds.parse().ok())
        .unwrap_or_else(|| panic!("{picked}"));
    // No time zone moves half past by anything but quarters of an hour.
    assert_eq!(seconds % 900, 0);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!((300 * 86400..420 * 86400).contains(&(seconds - now)), "{picked}");
    rig.modal("minutes", Some("31"));
    assert_eq!(raw(&rig), format!("<t:{}:R>", seconds + 60));
}

#[test]
fn gif_alt_text_goes_on_the_pictures_of_an_embed() {
    let mut rig = Rig::new();
    rig.builtin("BetterGifAltText");
    let message = json!({
        "id": "5",
        "channel_id": "2",
        "embeds": [{
            "type": "gifv",
            "url": "https://tenor.com/view/happy-cat-dance-gif-123",
            "title": "Title",
            "thumbnail": { "url": "https://media.tenor.com/x.png" },
            "video": { "url": "https://media.tenor.com/x.mp4", "description": "Kept" },
        }],
    });
    let Some(Verdict::Replace(out)) = rig.before("MESSAGE_CREATE", &message.to_string()) else {
        panic!("the message was not changed");
    };
    let embed = serde_json::from_str::<Value>(&out).unwrap()["embeds"][0].clone();
    assert_eq!(embed["title"], "Title");
    assert_eq!(embed["thumbnail"]["description"], "GIF - happy cat dance gif");
    assert_eq!(embed["video"]["description"], "Kept");
}

#[test]
fn fix_images_quality_leaves_messages_alone_where_phoenix_builds_the_address() {
    static MODES: Mutex<Vec<Value>> = Mutex::new(Vec::new());
    MODES.lock().unwrap().clear();
    let mut rig = Rig::new();
    plugins::natives::register("setAttachmentQuality", |args| {
        MODES.lock().unwrap().push(args[0].clone());
        Ok(Value::Null)
    });
    settings_model::set("plugins.FixImagesQuality.originalImagesInChat", false);
    rig.builtin("FixImagesQuality");
    let message = json!({ "id": "5", "channel_id": "2", "attachments": [{
        "content_type": "image/png", "proxy_url": "https://media.discordapp.net/attachments/1/2/a.png?width=3", "width": 9, "height": 9,
    }] });
    assert!(!matches!(
        rig.before("MESSAGE_CREATE", &message.to_string()),
        Some(Verdict::Replace(_))
    ));
    settings_model::set("plugins.FixImagesQuality.originalImagesInChat", true);
    rig.engine.handle(Task::Setting(
        "plugins.FixImagesQuality.originalImagesInChat".to_owned(),
    ));
    rig.disable("FixImagesQuality");
    assert_eq!(*MODES.lock().unwrap(), [json!("full"), json!("original"), Value::Null]);
    settings_model::set("plugins.FixImagesQuality.originalImagesInChat", false);
}

#[test]
fn settings_vencord_saved_are_taken_over() {
    let mut rig = Rig::new();
    settings_model::set("plugins.iLoveSpam.enabled", true);
    settings_model::put("plugins.SilentMessageToggle.persistState", json!(true));
    settings_model::put("plugins.GifProviderSwitcher.provider", json!("giphy"));
    for name in ["ILoveSpam", "SilentMessageToggle", "GifProviderSwitcher"] {
        rig.builtin(name);
    }
    assert_eq!(
        settings_model::value("plugins.SilentMessageToggle.persistState"),
        Some(json!("channels"))
    );
    let tree = rig.render_ui("GifProviderSwitcher", "provider").unwrap();
    let chosen: Vec<_> = tree["children"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["value"] == true)
        .map(|row| &row["label"])
        .collect();
    assert_eq!(chosen, ["Giphy"]);
    settings_model::put("plugins.SilentMessageToggle.persistState", json!("none"));
    settings_model::put("plugins.GifProviderSwitcher.provider", Value::Null);
}

#[test]
fn a_presence_made_by_a_plugin_is_not_a_game() {
    let mut rig = Rig::new();
    let rest = rig.record_rest();
    settings_model::put(
        "plugins.CustomRPC.profiles",
        json!([{ "id": "a", "appName": "Nothing", "appID": "" }]),
    );
    rig.builtin("AutoDNDWhilePlaying");
    crate::plugin_api::user_settings::ingest("READY", &json!({ "user_settings_proto": "WgoKCAoGb25saW5l" }));
    rig.after(
        "READY",
        &json!({ "user": { "id": SELF }, "sessions": [{ "status": "online", "activities": [] }] }).to_string(),
    );
    let mut presence = |activity: Value| {
        let data = json!({ "user": { "id": SELF }, "status": "online", "activities": [activity] });
        rig.after("PRESENCE_UPDATE", &data.to_string());
        rig.pump();
        rest.lock().unwrap().len()
    };
    let custom = json!({ "type": 0, "name": "Nothing", "application_id": "0" });
    assert_eq!(presence(custom), 0);
    let music = json!({ "type": 0, "name": "some music", "application_id": "1108588077900898414" });
    assert_eq!(presence(music), 0);
    assert_eq!(presence(json!({ "type": 0, "name": "Nothing" })), 1);
    settings_model::put("plugins.CustomRPC.profiles", json!([]));
    crate::api::rest::clear_test_mock();
}

#[test]
fn friend_invites_can_be_made_from_the_command_list() {
    let mut rig = Rig::new();
    let requests = answer(|_, _| json!({ "code": "abc", "uses": 0, "max_uses": 5 }));
    rig.builtin("FriendInvites");
    let send = |content: &str| json!({ "channelId": "1", "content": content, "nonce": "2" }).to_string();
    for (text, method) in [
        ("/create-friend-invite", "POST"),
        ("/view friend invites", "GET"),
        ("/revoke-friend-invites", "DELETE"),
    ] {
        assert!(
            matches!(rig.before("equicord:send", &send(text)), Some(Verdict::Drop)),
            "{text}"
        );
        rig.pump();
        assert_eq!(last(&requests, method)["path"], "/users/@me/invites");
    }
    assert!(!matches!(
        rig.before("equicord:send", &send("/constructor")),
        Some(Verdict::Drop)
    ));
    crate::api::rest::clear_test_mock();
}

#[test]
fn the_invite_pause_row_follows_the_server_and_your_permissions() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let guild = |id: &str, owner: &str, features: Value| json!({ "id": id, "owner_id": owner, "features": features, "roles": [] });
    let ready = json!({
        "user": { "id": SELF, "username": "thororen" },
        "guilds": [guild("10", SELF, json!([])), guild("20", SELF, json!(["INVITES_DISABLED"])), guild("30", "1", json!([]))],
    });
    crate::api::state::ingest("READY", &ready.to_string());
    rig.builtin("PauseInvitesForever");
    let mut row = |guild: &str| {
        let menu = json!({
            "navId": "guild-context", "guildId": guild, "answers": {},
            "rows": [{ "owner": "PauseInvitesForever", "target": "guild-context", "id": "vc-pause-invites-forever" }],
        });
        let Some(Verdict::Replace(data)) = rig.before(crate::plugin_api::context_menu::OPEN_EVENT, &menu.to_string())
        else {
            panic!("the row was not answered");
        };
        serde_json::from_str::<Value>(&data).unwrap()["answers"]["PauseInvitesForever"]["vc-pause-invites-forever"]
            .clone()
    };
    let shown = row("10");
    assert!(shown.is_object() && !shown.to_string().contains("Resume"), "{shown}");
    assert_eq!(row("20")["label"], "Resume Invites");
    assert!(row("30").is_null());
    crate::api::state::reset();
}

#[cfg(windows)]
#[test]
fn the_console_runs_what_is_typed_next_to_the_shortcuts() {
    let mut rig = Rig::new();
    log_in();
    rig.with_modals("ConsoleShortcuts");
    let plugin = plugins::all()
        .into_iter()
        .find(|plugin| plugin.name == "ConsoleShortcuts")
        .unwrap();
    toolbox_click(plugin, "Open Console");
    rig.pump();
    for (code, shown) in [
        ("me.username", "\"thororen\""),
        ("$_.length + 1", "9"),
        (
            "UserStore.getCurrentUser().id === findStore('UserStore').getCurrentUser().id",
            "true",
        ),
        ("Stores.me().username", "\"thororen\""),
        ("Promise.resolve([1])", "[\n  1\n]"),
        ("missing", "ReferenceError"),
    ] {
        rig.modal("code", Some(code));
        rig.modal("run", None);
        let modal = rig.storage("ConsoleShortcuts")["modal"]["body"]["children"][1]["children"][0].clone();
        assert_eq!(modal["children"][0]["text"], format!("> {code}"));
        let result = modal["children"][1]["text"].as_str().unwrap();
        assert!(result.starts_with(shown), "{code}: {result}");
    }
    crate::api::state::reset();
}

#[test]
fn a_support_message_offers_to_send_the_debug_info() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    let ready = json!({
        "user": { "id": SELF, "username": "thororen" },
        "guilds": [{ "id": "1173279886065029291", "owner_id": SELF, "roles": [], "channels": [{ "id": "40", "type": 0 }] }],
    });
    crate::api::state::ingest("READY", &ready.to_string());
    let requests = answer(|_, _| json!({}));
    rig.builtin("SupportHelper");
    let message = json!({ "content": "Please run /equicord-debug", "author": { "id": "1", "username": "nobody" } });
    let shown = rig.message_accessory("SupportHelper", 40, 41, message);
    assert_valid_ui_node(&shown, "SupportHelper");
    assert_eq!(shown["children"][0]["label"], "Run /equicord-debug");
    rig.click(
        "message_accessory",
        "SupportHelper",
        "SupportHelper",
        json!({ "action": "debug", "channelId": "40", "messageId": "41" }),
    );
    let sent = last(&requests, "POST");
    assert_eq!(sent["path"], "/channels/40/messages");
    assert!(sent["body"]["content"].as_str().unwrap().contains("Discord Phoenix"));
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

#[test]
fn music_presence_is_handed_to_the_loader_and_taken_back() {
    static ACTIVITIES: Mutex<Vec<Value>> = Mutex::new(Vec::new());
    ACTIVITIES.lock().unwrap().clear();
    let mut rig = Rig::new();
    crate::api::state::reset();
    plugins::natives::register("setLocalActivity", |args| {
        ACTIVITIES.lock().unwrap().push(args[1].clone());
        Ok(json!(true))
    });
    answer(|_, path| {
        if path.starts_with("https://api.listenbrainz.org/") {
            json!({ "payload": { "listens": [{ "playing_now": true, "track_metadata": {
                "track_name": "Song", "artist_name": "Band", "release_name": "Album", "additional_info": { "recording_mbid": "a" },
            } }] } })
        } else {
            json!([])
        }
    });
    settings_model::put("plugins.MusicRichPresence.scrobblerBackend", json!("listenbrainz"));
    settings_model::put("plugins.MusicRichPresence.username", json!("nobody"));
    rig.builtin("MusicRichPresence");
    rig.pump();
    rig.disable("MusicRichPresence");
    let activities = ACTIVITIES.lock().unwrap();
    assert_eq!(activities.len(), 2, "{activities:?}");
    assert_eq!(activities[0]["details"], "Song");
    assert_eq!(activities[0]["state"], "Band");
    assert_eq!(activities[1], Value::Null);
    settings_model::put("plugins.MusicRichPresence.username", json!(""));
    crate::api::rest::clear_test_mock();
}

#[test]
fn silent_typing_reads_vencords_settings_and_has_its_command() {
    let mut rig = Rig::new();
    settings_model::put("plugins.SilentTyping.isEnabled", json!(false));
    rig.builtin("SilentTyping");
    let enabled = || settings_model::value("plugins.SilentTyping.enabledGlobally");
    assert_eq!(enabled(), Some(json!(false)));
    let command = json!({ "channelId": "1", "content": "/silenttype", "nonce": "2" }).to_string();
    assert!(matches!(rig.before("equicord:send", &command), Some(Verdict::Drop)));
    rig.engine.fire_all_timers();
    assert_eq!(enabled(), Some(json!(true)));
}

static NATIVE_CALLS: Mutex<Vec<(&str, Value)>> = Mutex::new(Vec::new());

/// Keeps what a plugin hands to these natives, which answer null.
macro_rules! keep_calls {
    ($($name:literal),+ $(,)?) => {
        NATIVE_CALLS.lock().unwrap().clear();
        $(plugins::natives::register($name, |args| {
            NATIVE_CALLS.lock().unwrap().push(($name, args.clone()));
            Ok(Value::Null)
        });)+
    };
}

fn native_calls(name: &str) -> Vec<Value> {
    let calls = NATIVE_CALLS.lock().unwrap();
    calls
        .iter()
        .filter(|(called, _)| *called == name)
        .map(|(_, args)| args.clone())
        .collect()
}

#[test]
fn the_devices_page_shows_names_exact_times_and_what_is_new_once() {
    let mut rig = Rig::new();
    log_in();
    let session = |id: &str, os: &str, platform: &str| {
        json!({
            "id_hash": id,
            "approx_last_used_time": "2026-01-02T03:04:05Z",
            "client_info": { "os": os, "platform": platform, "location": "Oslo" },
        })
    };
    let listed = json!({ "user_sessions": [session("pc", "Windows", "Discord Client"), session("phone", "Android", "Discord Android")] });
    let answered = listed.clone();
    let _requests = answer(move |_, path| {
        if path == "/auth/sessions" {
            answered.clone()
        } else {
            json!({})
        }
    });
    rig.with_modals("BetterSessions");
    let open = |rig: &mut Rig| {
        super::reply(rig, "equicord:sessions-response", "/auth/sessions", listed.clone()).unwrap()["user_sessions"]
            .clone()
    };
    let page = open(&mut rig);
    assert_eq!(page[0]["client_info"]["os"], "Windows");
    assert_eq!(page[0]["client_info"]["platform"], "NEW · Discord Client");
    let place = page[0]["client_info"]["location"].as_str().unwrap();
    assert!(place.starts_with("Oslo · ") && place.contains("2026"), "{place}");
    assert_eq!(open(&mut rig)[0]["client_info"]["platform"], "Discord Client");

    for id in ["pc", "phone"] {
        rig.click("device_row", "BetterSessions", id, json!({ "action": "rename" }));
        rig.modal("name", Some(" Mine "));
        rig.modal("save", None);
    }
    // The open page still has the old name in its row.
    let rows = visible_for_slot("device_row");
    assert!(rows.iter().all(|row| row.meta["node"].to_string().contains("Mine*")));
    let page = open(&mut rig);
    assert_eq!(page[0]["client_info"]["os"], "Mine*");
    assert_eq!(page[0]["client_info"]["platform"], "Windows · Discord Client");
    // Phoenix draws a phone for exactly this system.
    assert_eq!(page[1]["client_info"]["os"], "Android");
    assert_eq!(page[1]["client_info"]["platform"], "Mine* · Discord Android");
    let rows = visible_for_slot("device_row");
    assert!(rows.iter().all(|row| !row.meta["node"].to_string().contains("Mine*")));
    assert_valid_ui_node(&rows[0].meta["node"], "BetterSessions.row");

    // Another account has other sessions, which must not end the ones that have names.
    crate::api::state::ingest("USER_UPDATE", &json!({ "id": "1", "username": "nobody" }).to_string());
    assert!(super::reply(&mut rig, "equicord:sessions-response", "/auth/sessions", listed.clone()).is_none());
    rig.after("READY", "{}");
    assert!(visible_for_slot("device_row").is_empty());
    assert_eq!(open(&mut rig)[0]["client_info"]["os"], "Windows");
    log_in();
    rig.after("READY", "{}");
    assert_eq!(open(&mut rig)[0]["client_info"]["os"], "Mine*");
    crate::plugin_api::notifications::clear_log();
    rig.disable("BetterSessions");
    assert!(visible_for_slot("device_row").is_empty());
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

#[test]
fn a_connection_is_opened_as_a_link_other_plugins_see() {
    let mut rig = Rig::new();
    keep_calls!("openLink", "openExternal");
    rig.builtin("ShowConnections");
    let click = json!({ "slot": "profile_section", "owner": "ShowConnections", "action": "https://steamcommunity.com/profiles/1" });
    rig.after("equicord:extension-click", &click.to_string());
    rig.pump();
    assert_eq!(
        native_calls("openLink"),
        [json!(["https://steamcommunity.com/profiles/1"])]
    );
    assert!(native_calls("openExternal").is_empty());
}

#[test]
fn a_profile_discord_refuses_is_made_from_the_user() {
    const STRANGER: &str = "777777777777777777";
    let mut rig = Rig::new();
    crate::api::state::reset();
    let requests = answer(
        |_, _| json!({ "id": STRANGER, "username": "nobody", "public_flags": 1 << 22 | 1 << 6, "avatar": "a_00", "accent_color": 255 }),
    );
    rig.builtin("ValidUser");
    let refused = json!({
        "method": "GET", "url": format!("/users/{STRANGER}/profile?with_mutual_guilds=true"), "status": 404,
        "body": { "message": "Unknown User", "code": 10013 },
    })
    .to_string();
    assert!(matches!(
        rig.before("equicord:profile-refused", &refused),
        Some(Verdict::Pass)
    ));
    rig.pump();
    assert_eq!(requests.lock().unwrap().len(), 1);
    let Some(Verdict::Replace(made)) = rig.before("equicord:profile-refused", &refused) else {
        panic!("no profile was made");
    };
    let profile = serde_json::from_str::<Value>(&made).unwrap()["body"].clone();
    assert_eq!(profile["user"]["username"], "nobody");
    assert_eq!(profile["user_profile"]["accent_color"], 255);
    let badges: Vec<_> = profile["badges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|badge| badge["id"].clone())
        .collect();
    assert_eq!(badges, ["hypesquad_house_1", "active_developer", "premium"]);
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn a_press_on_a_profile_banner_opens_it() {
    use crate::plugin_api::surface_classes::{ElementId, MouseData, PointerTarget, PointerTargets, SurfaceEvent};
    let mut rig = Rig::new();
    crate::api::state::reset();
    plugins::natives::register("shownProfile", |args| {
        Ok(if args[0] == true { Value::Null } else { json!("1") })
    });
    plugins::natives::register("userBannerOverride", |_| Ok(json!("https://example.com/banner.png")));
    rig.with_modals("ViewIcons");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (reply, _done) = sync_channel(1);
    rig.engine.handle(Task::RenderSurface {
        surface: "profileBanner",
        deadline,
        reply,
    });
    let elements =
        json!([{ "id": "7", "surface": "profileBanner", "nativeId": "profile-banner", "bounds": [0, 0, 300, 105] }]);
    rig.engine.handle(Task::SurfaceFrame {
        window: 1,
        elements: elements.to_string(),
    });
    let press = |rig: &mut Rig, button, over: Option<&str>| {
        let target = |id, native_id: &str| PointerTarget {
            id,
            native_id: native_id.to_owned(),
            suppresses_hitbox: false,
            hover_actor: false,
            surface: "profileBanner",
            bounds: [0.0, 0.0, 300.0, 105.0],
            parent: None,
        };
        let banner = target(ElementId::Surface(7), "profile-banner");
        let targets = PointerTargets {
            target: Some(match over {
                Some(native_id) => PointerTarget {
                    parent: Some(Arc::new(banner)),
                    ..target(ElementId::Descendant(native_id.len() as u64), native_id)
                },
                None => banner,
            }),
            related: None,
        };
        let (reply, flags) = sync_channel(1);
        rig.engine.handle(Task::SurfacePointer {
            surface: "profileBanner",
            element: 7,
            event: SurfaceEvent::Down,
            input: MouseData {
                button,
                ..MouseData::default()
            },
            targets,
            flags: 0,
            deadline,
            reply,
        });
        rig.engine.fire_all_timers();
        rig.pump();
        flags.try_recv().unwrap()
    };
    assert_eq!(press(&mut rig, 2, None), 0);
    // The button on the banner keeps its click.
    assert_eq!(press(&mut rig, 0, Some("profile-banner-more-trigger")), 0);
    assert_eq!(rig.storage("ViewIcons")["modal"], Value::Null);
    assert_eq!(press(&mut rig, 0, Some("profile-banner-art")), 3);
    assert_eq!(
        rig.storage("ViewIcons")["modal"]["body"]["src"],
        "https://example.com/banner.png"
    );
}

#[test]
fn edit_users_shows_images_from_this_computer_and_draws_the_tags_phoenix_lacks() {
    const IMAGE: &str = "data:image/png;base64,iVBORw0KGgo=";
    const USER: &str = "777777777777777777";
    let mut rig = Rig::new();
    keep_calls!("setUserAvatar", "setUserBanner");
    settings_model::put("plugins.EditUsers.users", json!({ USER: { "tag": "ORIGINAL_POSTER" } }));
    let (_, code) = BUILTIN
        .iter()
        .find(|(_, code)| code.starts_with("// @name EditUsers\n"))
        .unwrap();
    settings_model::set("plugins.EditUsers.enabled", true);
    let seeded = format!(
        "equicord.dataStore.createStore('VencordEditUsers', 'images').set('{USER}', {{ avatar: '{IMAGE}', banner: '{IMAGE}' }});\n{code}"
    );
    rig.load("EditUsers", &seeded);
    rig.pump();
    assert_eq!(native_calls("setUserAvatar").last(), Some(&json!([USER, IMAGE])));
    assert_eq!(native_calls("setUserBanner").last(), Some(&json!([USER, IMAGE])));

    let message = json!({ "id": "5", "channel_id": "2", "content": "hi", "author": { "id": USER, "username": "nobody", "bot": true }, "member": { "avatar": "cd" } });
    let Some(Verdict::Replace(live)) = rig.before("MESSAGE_CREATE", &message.to_string()) else {
        panic!("the message was not changed");
    };
    let live: Value = serde_json::from_str(&live).unwrap();
    // Without a banner of its own Phoenix would not ask for one.
    assert!(live["author"]["banner"].is_string());
    assert_eq!(live["author"]["bot"], false);
    assert_eq!(live["member"]["avatar"], Value::Null);
    rig.disable("EditUsers");
    rig.pump();
    assert_eq!(native_calls("setUserAvatar").last(), Some(&json!([USER, null])));
    settings_model::put("plugins.EditUsers.users", json!({}));
}

#[test]
fn edit_users_reads_a_backup_with_large_images() {
    use base64::Engine;
    const USER: &str = "777777777777777777";
    let mut rig = Rig::new();
    keep_calls!("setUserAvatar", "setUserBanner", "showToast");
    // Noise, which a PNG cannot make smaller.
    let mut seed = 1u32;
    let noise = image::RgbImage::from_fn(1200, 900, |_, _| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb([(seed >> 8) as u8, (seed >> 16) as u8, (seed >> 24) as u8])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    noise.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    assert!(encoded.len() > 4 << 20);
    let backup = json!({ USER: { "banner": format!("data:image/png;base64,{encoded}") } }).to_string();
    let (_, code) = BUILTIN
        .iter()
        .find(|(_, code)| code.starts_with("// @name EditUsers\n"))
        .unwrap();
    settings_model::set("plugins.EditUsers.enabled", true);
    let seeded = format!(
        "((equicord) => {{\n{code}}})({{ ...equicord, files: {{ ...equicord.files, pickJson: async () => {} }} }});",
        json!(backup)
    );
    rig.load("EditUsers", &seeded);
    rig.pump();
    rig.ui_action("EditUsers", "", "import", None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while native_calls("showToast").is_empty() && std::time::Instant::now() < deadline {
        rig.pump();
        rig.engine.fire_all_timers();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(native_calls("showToast")[0][0], "Imported images of 1 user.");
    let calls = native_calls("setUserBanner");
    let banner = calls.last().unwrap()[1].as_str().unwrap();
    assert!(banner.starts_with("data:image/png;base64,") && banner.len() < 2 << 20);
    rig.disable("EditUsers");
}

#[test]
fn the_profile_editor_copies_the_colors_of_the_own_theme() {
    let mut rig = Rig::new();
    crate::api::state::reset();
    keep_calls!("copyToClipboard", "showToast");
    rig.builtin("FakeProfileThemes");
    let button = visible_for_slot("profile_editor");
    assert_valid_ui_node(&button[0].meta["node"], "FakeProfileThemes.editor");
    rig.click(
        "profile_editor",
        "FakeProfileThemes",
        "copy",
        json!({ "action": "copy" }),
    );
    assert!(native_calls("copyToClipboard").is_empty());
    rig.ui_action("FakeProfileThemes", "", "primary", Some("#ff0000"));
    rig.click(
        "profile_editor",
        "FakeProfileThemes",
        "copy",
        json!({ "action": "copy" }),
    );
    let copied = native_calls("copyToClipboard")[0][0].as_str().unwrap().to_owned();
    let hidden: String = copied
        .trim()
        .chars()
        .filter_map(|char| char::from_u32(char as u32 - 0xe0000))
        .collect();
    assert_eq!(hidden, "[#ff0000,#000000]");
    rig.disable("FakeProfileThemes");
}

#[test]
fn default_emojis_are_taken_out_of_the_recents_in_the_settings() {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    let mut rig = Rig::new();
    log_in();
    // Field 6, the emoji map, with the keys "joy" and "wave". One byte tells the length of each part.
    let entry = |name: &str| {
        let mut entry = vec![0x0a, name.len() as u8];
        entry.extend(name.as_bytes());
        [vec![0x0a, entry.len() as u8], entry].concat()
    };
    let map = [entry("joy"), entry("wave"), entry("fire")].concat();
    let settings = [vec![0x32, map.len() as u8], map].concat();
    // Discord keeps what it was last sent.
    let kept = Arc::new(Mutex::new(json!({ "settings": STANDARD.encode(settings) })));
    let discord = kept.clone();
    crate::api::rest::set_test_mock(Some(move |request: &Value| {
        let mut kept = discord.lock().unwrap();
        if request["method"] == "PATCH" {
            *kept = body_of(request);
        }
        let text = kept.to_string();
        Ok(crate::api::rest::Response {
            status: 200,
            headers: BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
    rig.builtin("ExpressionManager");
    rig.pump();
    let list = |rig: &mut Rig| rig.render_ui("ExpressionManager", "defaultRecents").unwrap();
    let page = list(&mut rig);
    assert_valid_ui_node(&page, "ExpressionManager.defaultRecents");
    assert!(page.to_string().contains(":joy:") && page.to_string().contains(":wave:"));
    // Two quick clicks, the second must not bring back what the first removed.
    for name in ["joy", "fire"] {
        rig.ui_action("ExpressionManager", "defaultRecents", &format!("remove:6:{name}"), None);
    }
    rig.pump();
    let left = STANDARD
        .decode(kept.lock().unwrap()["settings"].as_str().unwrap())
        .unwrap();
    let left = String::from_utf8_lossy(&left).into_owned();
    assert!(
        left.contains("wave") && !left.contains("joy") && !left.contains("fire"),
        "{left:?}"
    );
    let page = list(&mut rig).to_string();
    assert!(
        !page.contains(":joy:") && !page.contains(":fire:") && page.contains(":wave:"),
        "{page}"
    );
    rig.disable("ExpressionManager");
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}
