use super::*;

const SELF: &str = "848339671629299742";
const OTHER: &str = "1000000000000000001";
const GUILD: &str = "1500000000000000001";
const CHANNEL: &str = "1500000000000000002";
/// Both sent on the same day.
const FIRST: &str = "1500000000000000003";
const SECOND: &str = "1500000000100000004";

impl Rig {
    /// Loads a plugin with these natives in place of Phoenix's, each keeping what it was last called with.
    fn with_natives(&mut self, name: &str, natives: &str) {
        let (_, code) = BUILTIN
            .iter()
            .find(|(_, code)| code.starts_with(&format!("// @name {name}\n")))
            .unwrap();
        settings_model::set(&format!("plugins.{name}.enabled"), true);
        let stub = r#"
            })((() => {
                const calls = [];
                const record = name => (...args) => {
                    calls.push([name, ...args]);
                    equicord.storage.set("calls", calls);
                    return name === "editingMessage" ? "EDITED" : true;
                };
                const natives = Object.fromEntries("NATIVES".split(" ").map(name => [name, record(name)]));
                const commands = { ...equicord.commands, sendBotMessage: record("sendBotMessage") };
                return { ...equicord, commands, native: { ...equicord.native, readClipboard: () => "https://example.com/", draftUploads: UPLOADS, ...natives } };
            })());
        "#
        .replace("NATIVES", natives)
        .replace("EDITED", FIRST)
        .replace(
            "UPLOADS",
            r#"() => [{ id: "7", filename: "a.png", url: "https://upload.libdiscord.invalid/1/7", size: 9, width: 2, height: 3 }]"#,
        );
        self.load(name, &["((equicord) => {\n", code, &stub].concat());
        self.pump();
    }

    fn calls(&mut self, plugin: &str, native: &str) -> Vec<Value> {
        self.pump();
        let calls = self.storage(plugin)["calls"].take();
        let mut calls: Vec<Value> = calls.as_array().cloned().unwrap_or_default();
        calls.retain(|call| call[0] == native);
        calls
    }

    fn last_call(&mut self, plugin: &str, native: &str) -> Value {
        self.calls(plugin, native)
            .pop()
            .unwrap_or_else(|| panic!("{plugin} did not call {native}"))
    }

    fn patched_menu(&mut self, menu: &Value) -> Value {
        match self.before("equicord:context-menu-patch", &menu.to_string()) {
            Some(Verdict::Replace(data)) => serde_json::from_str::<Value>(&data).unwrap()["children"].take(),
            _ => Value::Null,
        }
    }
}

fn log_in() {
    crate::api::state::reset();
    for (event, data) in [
        ("USER_UPDATE", json!({ "id": SELF, "username": "thororen" })),
        (
            "GUILD_CREATE",
            json!({
                "id": GUILD, "name": "Server", "owner_id": SELF, "roles": [], "members": [],
                "channels": [{ "id": CHANNEL, "type": 0, "name": "general", "guild_id": GUILD }],
            }),
        ),
    ] {
        crate::api::state::ingest(event, &data.to_string());
    }
}

fn message(id: &str, author: &str, more: Value) -> Value {
    let mut message = json!({
        "id": id, "channel_id": CHANNEL, "guild_id": GUILD, "type": 0, "content": "",
        "author": { "id": author, "username": if author == SELF { "thororen" } else { "nobody" }, "global_name": "1" },
    });
    message
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    crate::api::state::ingest("MESSAGE_CREATE", &message.to_string());
    message
}

fn stored(id: &str) -> Value {
    crate::api::state::query("message", CHANNEL, id)
}

#[test]
fn a_reply_gets_the_time_of_the_message_it_answers() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("ReplyTimestamp", "watchReplies setReplyText");
    message(
        SECOND,
        OTHER,
        json!({ "type": 19, "message_reference": { "message_id": FIRST, "channel_id": CHANNEL } }),
    );
    message(
        FIRST,
        OTHER,
        json!({ "message_reference": { "message_id": SECOND, "channel_id": CHANNEL, "type": 1 } }),
    );
    for id in [SECOND, FIRST] {
        let shown = json!({ "channelId": CHANNEL, "messageId": id });
        rig.after("equicord:reply-shown", &shown.to_string());
    }
    let calls = rig.calls("ReplyTimestamp", "setReplyText");
    assert_eq!(calls.len(), 1, "a forward is no reply: {calls:?}");
    assert_eq!(calls[0][1], SECOND);
    let time = calls[0][2].as_str().unwrap();
    assert!(
        time.contains(':') && (time.ends_with("AM") || time.ends_with("PM")),
        "{time}"
    );
}

#[test]
fn spoilers_open_on_a_ctrl_click_and_stay_spoilers_in_an_edit() {
    let mut rig = Rig::new();
    log_in();
    rig.builtin("RevealAllSpoilers");
    message(
        FIRST,
        SELF,
        json!({
            "content": "a ||secret|| and `||code||`",
            "attachments": [{ "id": "1", "filename": "SPOILER_a.png", "flags": 8 }, { "id": "2", "filename": "b.png" }],
        }),
    );
    message(SECOND, OTHER, json!({ "content": "||other||" }));
    let click = |id: &str, event: Value| json!({ "messageId": id, "channelId": CHANNEL, "event": event }).to_string();
    rig.before("equicord:message-click", &click(FIRST, json!({ "type": "click" })));
    assert_eq!(stored(FIRST)["content"], "a ||secret|| and `||code||`");
    rig.before(
        "equicord:message-click",
        &click(FIRST, json!({ "type": "click", "ctrlKey": true })),
    );
    assert_eq!(stored(FIRST)["content"], "a secret and `||code||`");
    assert_eq!(stored(FIRST)["attachments"][0]["filename"], "a.png");
    assert_eq!(stored(FIRST)["attachments"][0]["flags"], 0);
    assert_eq!(stored(SECOND)["content"], "||other||");

    let edit = json!({ "channelId": CHANNEL, "messageId": FIRST, "content": "a secret and more" });
    let Some(Verdict::Replace(edited)) = rig.before("equicord:edit", &edit.to_string()) else {
        panic!("the edit was not answered");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&edited).unwrap()["content"],
        "a ||secret|| and more"
    );

    message(FIRST, SELF, json!({ "content": "||again||" }));
    rig.before(
        "equicord:message-click",
        &click(FIRST, json!({ "type": "click", "ctrlKey": true, "shiftKey": true })),
    );
    assert_eq!(stored(FIRST)["content"], "again");
    assert_eq!(stored(SECOND)["content"], "other");
    plugins::unregister("RevealAllSpoilers");
}

#[test]
fn a_link_pasted_over_a_selection_stays_a_bare_link() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("NoMaskedUrlPaste", "replaceInDraft");
    let draft = |rig: &mut Rig, draft: &str| {
        rig.after(
            "equicord:draft-change",
            &json!({ "channelId": CHANNEL, "draft": draft }).to_string(),
        );
    };
    let select = |rig: &mut Rig, start: usize, selected: &str| {
        rig.after(
            "equicord:draft-selection",
            &json!({ "channelId": CHANNEL, "start": start, "selected": selected }).to_string(),
        );
    };
    draft(&mut rig, "é this now");
    select(&mut rig, 3, "this");
    draft(&mut rig, "é [this](https://example.com/) now");
    assert_eq!(
        rig.calls("NoMaskedUrlPaste", "replaceInDraft"),
        [json!([
            "replaceInDraft",
            3,
            "[this](https://example.com/)",
            "https://example.com/"
        ])]
    );
    // One that was typed, and one that is not what the clipboard holds.
    draft(&mut rig, "this");
    draft(&mut rig, "[this](https://example.com/)");
    draft(&mut rig, "this");
    select(&mut rig, 0, "this");
    draft(&mut rig, "[this](https://example.org/)");
    assert_eq!(rig.calls("NoMaskedUrlPaste", "replaceInDraft").len(), 1);
}

#[test]
fn a_name_is_labelled_in_place_of_changing_the_message() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("ShowMeYourName", "watchNames setNameLabel");
    rig.pump();
    let watched = rig.last_call("ShowMeYourName", "watchNames");
    assert_eq!(
        watched[1],
        json!({ "messages": true, "mentions": true, "memberList": true })
    );
    let created = message(FIRST, OTHER, json!({ "member": { "nick": "Nick" } }));
    assert!(!matches!(
        rig.before("MESSAGE_CREATE", &created.to_string()),
        Some(Verdict::Replace(_))
    ));
    let shown = json!({ "guildId": GUILD, "userId": OTHER, "name": "Nick", "channelId": CHANNEL, "messageId": FIRST });
    rig.after("equicord:name-shown", &shown.to_string());
    let label = rig.last_call("ShowMeYourName", "setNameLabel");
    assert_eq!(
        (&label[1], &label[2], &label[3]),
        (&json!(GUILD), &json!(OTHER), &json!("Nick"))
    );
    assert_eq!(label[4]["name"], "Nick");
    assert_eq!(
        label[4]["rest"],
        json!([
            { "text": " [1]", "brightness": -25 },
            { "text": " (@nobody)", "brightness": -25 },
        ])
    );
}

#[test]
fn the_name_above_a_reply_is_labelled_as_well() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("ShowMeYourName", "watchNames setNameLabel watchReplyNames setReplyName");
    rig.pump();
    assert_eq!(rig.last_call("ShowMeYourName", "watchReplyNames")[1], true);
    let quoted = message(FIRST, OTHER, json!({ "guild_id": null }));
    let reply = message(SECOND, SELF, json!({ "type": 19, "referenced_message": quoted }));
    assert!(!matches!(
        rig.before("MESSAGE_CREATE", &reply.to_string()),
        Some(Verdict::Replace(_))
    ));
    let shown = json!({ "channelId": CHANNEL, "messageId": SECOND, "name": "Nick" });
    rig.after("equicord:reply-name-shown", &shown.to_string());
    assert_eq!(
        rig.last_call("ShowMeYourName", "setReplyName"),
        json!(["setReplyName", SECOND, "Nick", "Nick [1] (@nobody)"])
    );
    rig.disable("ShowMeYourName");
    assert_eq!(rig.last_call("ShowMeYourName", "watchReplyNames")[1], false);
}

#[test]
fn the_character_counter_hides_the_nitro_offer_while_it_runs() {
    let mut rig = Rig::new();
    log_in();
    crate::plugin_api::extensions::record_active_channel(CHANNEL.parse().unwrap());
    rig.with_natives("CharacterCounter", "hideLimitBanner");
    assert_eq!(
        rig.last_call("CharacterCounter", "hideLimitBanner"),
        json!(["hideLimitBanner", true])
    );
    rig.disable("CharacterCounter");
    assert_eq!(
        rig.last_call("CharacterCounter", "hideLimitBanner"),
        json!(["hideLimitBanner", false])
    );
}

#[test]
fn a_reply_pings_only_who_is_listed() {
    let mut rig = Rig::new();
    log_in();
    settings_model::put("plugins.NoReplyMention.userList", json!("1000000000000000009"));
    rig.with_natives("NoReplyMention", "asksBeforeReply");
    let mut mention = |author: &str, mention: bool| {
        let reply = json!({
            "messageId": FIRST, "channelId": CHANNEL, "guildId": GUILD, "authorId": author,
            "mention": mention, "toggle": true,
        });
        match rig.before("equicord:reply-before", &reply.to_string()) {
            Some(Verdict::Replace(data)) => serde_json::from_str::<Value>(&data).unwrap()["mention"].as_bool(),
            _ => None,
        }
    };
    assert_eq!(mention(OTHER, true), Some(false));
    assert_eq!(mention("1000000000000000009", true), Some(true));
    assert_eq!(mention("1000000000000000009", false), Some(false));
    assert_eq!(mention(SELF, false), None);
    settings_model::put(
        "plugins.NoReplyMention.userList",
        json!("1234567890123445,1234567890123445"),
    );
}

#[test]
fn ctrl_and_the_arrows_walk_through_the_messages_to_reply_to() {
    let mut rig = Rig::new();
    log_in();
    crate::plugin_api::extensions::record_active_channel(CHANNEL.parse().unwrap());
    rig.with_natives("QuickReply", "replyToMessage editMessage closeReply closeEditor");
    message(FIRST, SELF, json!({ "content": "mine" }));
    message(SECOND, OTHER, json!({ "content": "theirs" }));
    let mut press = |key: &str, shift: bool| {
        let data =
            json!({ "key": key, "ctrl": true, "alt": false, "meta": false, "shift": shift, "textInputFocused": true });
        assert!(matches!(
            rig.before("equicord:keydown", &data.to_string()),
            Some(Verdict::Drop)
        ));
    };
    press("up", false);
    press("up", false);
    press("up", true);
    // Past the newest message the reply ends, and the walk starts over from there.
    press("down", false);
    press("down", false);
    press("up", false);
    press("down", true);
    let replies = rig.calls("QuickReply", "replyToMessage");
    assert_eq!(
        replies.iter().map(|call| call[2].clone()).collect::<Vec<_>>(),
        [SECOND, FIRST, SECOND, SECOND]
    );
    assert_eq!(rig.calls("QuickReply", "closeReply"), [json!(["closeReply", CHANNEL])]);
    assert_eq!(rig.last_call("QuickReply", "editMessage")[2], FIRST);
    assert_eq!(rig.calls("QuickReply", "closeEditor").len(), 1);
}

#[test]
fn the_typing_line_names_who_types_until_they_send() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("TypingTweaks", "setTypers");
    let typing = json!({
        "channel_id": CHANNEL, "guild_id": GUILD, "user_id": OTHER, "timestamp": 1,
        "member": { "nick": "Nick", "user": { "id": OTHER, "username": "nobody", "avatar": null } },
    });
    rig.before("TYPING_START", &typing.to_string());
    let line = rig.last_call("TypingTweaks", "setTypers");
    assert_eq!(line[1], CHANNEL);
    assert_eq!(line[2]["typers"][0]["name"], "Nick");
    assert!(
        line[2]["typers"][0]["avatar"]
            .as_str()
            .unwrap()
            .starts_with("https://cdn.discordapp.com/embed/avatars/")
    );
    let sent = message(FIRST, OTHER, json!({}));
    rig.before("MESSAGE_CREATE", &sent.to_string());
    assert_eq!(
        rig.last_call("TypingTweaks", "setTypers"),
        json!(["setTypers", CHANNEL, null])
    );
}

#[test]
fn a_channel_row_shows_who_types_unless_it_is_muted() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("TypingIndicator", "watchChannelRows setChannelTyping redrawChannelRows");
    let typing = json!({
        "channel_id": CHANNEL, "guild_id": GUILD, "user_id": OTHER,
        "member": { "user": { "id": OTHER, "username": "nobody", "avatar": "abc" } },
    });
    rig.after("TYPING_START", &typing.to_string());
    let shown = rig.last_call("TypingIndicator", "setChannelTyping");
    assert_eq!(shown[1], CHANNEL);
    assert!(shown[2]["avatars"][0].as_str().unwrap().contains(OTHER), "{shown}");
    assert_eq!(shown[2]["tooltip"], "nobody is typing...");
    let muted = json!({ "guild_id": GUILD, "channel_overrides": [{ "channel_id": CHANNEL, "muted": true }] });
    rig.after("USER_GUILD_SETTINGS_UPDATE", &muted.to_string());
    assert_eq!(rig.last_call("TypingIndicator", "setChannelTyping")[2], Value::Null);
}

#[test]
fn emoji_suggestions_follow_the_settings() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("NoServerEmojis", "setSuggestedServerEmojis");
    let shown = |rig: &mut Rig| rig.last_call("NoServerEmojis", "setSuggestedServerEmojis")[1].clone();
    assert_eq!(shown(&mut rig), "onlyUnicode");
    rig.disable("NoServerEmojis");
    assert_eq!(shown(&mut rig), "all");
}

#[test]
fn a_search_result_menu_gets_the_rows_of_the_chat_menu() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives(
        "FullSearchContext",
        "copyToClipboard editMessage replyToMessage openChannel forwardMessage openMessageThread reportMessage",
    );
    message(FIRST, SELF, json!({ "content": "found" }));
    message(SECOND, OTHER, json!({ "content": "theirs" }));
    let mut menu = json!({
        "navId": "message", "navIds": ["message", "message-actions"], "channelId": CHANNEL, "guildId": GUILD,
        "messageId": FIRST, "userId": SELF,
        "children": [[{ "id": "pin", "label": "Pin Message", "native": 0 }], [{ "id": "id", "label": "Copy Message ID", "native": 1 }]],
    });
    let rows = rig.patched_menu(&menu);
    let labels: Vec<&str> = rows[0]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["label"].as_str())
        .collect();
    assert_eq!(
        &labels[..6],
        [
            "Add Reaction",
            "Edit Message",
            "Reply",
            "Forward",
            "Create Thread",
            "Copy Text"
        ]
    );
    let on_message = json!({ "target": "message", "channelId": CHANNEL, "messageId": FIRST });
    rig.click(
        "context_menu",
        "FullSearchContext",
        "vc-full-search-copy-text",
        on_message.clone(),
    );
    assert_eq!(rig.last_call("FullSearchContext", "copyToClipboard")[1], "found");
    rig.click("context_menu", "FullSearchContext", "vc-full-search-reply", on_message);
    assert_eq!(rig.last_call("FullSearchContext", "openChannel")[3], FIRST);
    assert_eq!(rig.last_call("FullSearchContext", "replyToMessage")[2], FIRST);
    for (row, native) in [("forward", "forwardMessage"), ("thread", "openMessageThread")] {
        let on_message = json!({ "target": "message", "channelId": CHANNEL, "messageId": FIRST });
        rig.click(
            "context_menu",
            "FullSearchContext",
            &format!("vc-full-search-{row}"),
            on_message,
        );
        assert_eq!(rig.last_call("FullSearchContext", native)[2], FIRST);
    }
    assert!(!rows.to_string().contains("Report Message"));
    menu["messageId"] = json!(SECOND);
    menu["userId"] = json!(OTHER);
    assert!(rig.patched_menu(&menu).to_string().contains("Report Message"));

    menu["children"][0][0] = json!({ "id": "reply", "label": "Reply", "native": 0 });
    let rows = rig.patched_menu(&menu);
    assert!(!rows.to_string().contains("vc-full-search"), "{rows}");
}

#[test]
fn a_welcome_message_offers_every_greet_sticker() {
    let mut rig = Rig::new();
    log_in();
    let requests = rig.record_rest();
    rig.builtin("GreetStickerPicker");
    message(FIRST, OTHER, json!({ "type": 7 }));
    message(SECOND, OTHER, json!({}));
    let menu = |id: &str| {
        json!({
            "navId": "message", "navIds": ["message", "message-actions"], "channelId": CHANNEL, "guildId": GUILD,
            "messageId": id, "children": [[{ "id": "reply", "label": "Reply", "native": 0 }]],
        })
    };
    assert!(!rig.patched_menu(&menu(SECOND)).to_string().contains("greet-"));
    let rows = rig.patched_menu(&menu(FIRST)).to_string();
    for sticker in ["Wumpus", "Nelly", "Clyde", "Choco", "Doggo", "Peach"] {
        assert!(rows.contains(sticker), "{sticker}: {rows}");
    }
    let on_message = json!({ "target": "message", "channelId": CHANNEL, "messageId": FIRST });
    rig.click(
        "context_menu",
        "GreetStickerPicker",
        "greet-751606379340365864",
        on_message,
    );
    let requests = requests.lock().unwrap();
    let request = requests.last().unwrap();
    assert_eq!(request["path"], format!("/channels/{CHANNEL}/greet"));
    let body = match request["body"].as_str() {
        Some(text) => serde_json::from_str(text).unwrap(),
        None => request["body"].clone(),
    };
    assert_eq!(body["sticker_ids"], json!(["751606379340365864"]));
    assert_eq!(body["message_reference"]["message_id"], FIRST);
    drop(requests);
    crate::api::rest::clear_test_mock();
    plugins::unregister("GreetStickerPicker");
}

#[test]
fn role_colors_reach_only_the_places_that_are_on() {
    let mut rig = Rig::new();
    log_in();
    settings_model::set("plugins.RoleColorEverywhere.colorChatMessages", true);
    rig.with_natives("RoleColorEverywhere", "setRoleColors");
    assert_eq!(
        rig.last_call("RoleColorEverywhere", "setRoleColors")[1],
        json!({ "chatMentions": true, "memberList": true, "voiceUsers": true, "messageText": 30 })
    );
    settings_model::set("plugins.RoleColorEverywhere.colorChatMessages", false);
}

#[test]
fn a_picked_sticker_is_left_to_phoenix_where_it_can_wait() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("StickerPaste", "holdPickedStickers");
    assert_eq!(rig.last_call("StickerPaste", "holdPickedStickers")[1], true);
    let alone = json!({ "channelId": CHANNEL, "content": "", "nonce": "2", "stickerIds": ["5"] }).to_string();
    assert!(!matches!(rig.before("equicord:send", &alone), Some(Verdict::Drop)));
}

#[test]
fn reactions_show_who_reacted_and_a_click_on_one_opens_them() {
    let mut rig = Rig::new();
    log_in();
    let reactors = json!([{ "id": OTHER, "username": "nobody", "avatar": "abc" }]).to_string();
    crate::api::rest::set_test_mock(Some(move |_: &Value| {
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            text: reactors.clone(),
            bytes: reactors.clone().into_bytes(),
        })
    }));
    rig.with_natives("WhoReacted", "watchReactions setReactors openUserProfile");
    message(
        FIRST,
        SELF,
        json!({ "reactions": [{ "emoji": { "id": null, "name": "x" }, "count": 1 }] }),
    );
    let drawn = json!({ "channelId": CHANNEL, "messageId": FIRST, "emoji": "x", "burst": false });
    rig.after("equicord:reaction-shown", &drawn.to_string());
    for _ in 0..100 {
        if !rig.calls("WhoReacted", "setReactors").is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.engine.fire_due_timers();
    }
    let call = rig.last_call("WhoReacted", "setReactors");
    assert_eq!(call[1], FIRST);
    assert_eq!(
        (&call[4][0]["id"], &call[4][0]["name"]),
        (&json!(OTHER), &json!("nobody"))
    );
    assert_eq!(call[5], true);
    rig.after(
        "equicord:reactor-click",
        &json!({ "messageId": FIRST, "userId": OTHER }).to_string(),
    );
    assert_eq!(
        rig.last_call("WhoReacted", "openUserProfile"),
        json!(["openUserProfile", OTHER, GUILD])
    );
    crate::api::rest::clear_test_mock();
}

#[test]
fn files_pasted_into_an_edit_do_not_reach_the_message_box() {
    let mut rig = Rig::new();
    log_in();
    crate::plugin_api::extensions::record_active_channel(CHANNEL.parse().unwrap());
    rig.with_natives("AddAttachments", "editingMessage clipboardHasFiles");
    let paste = |rig: &mut Rig, ctrl: bool| {
        let key = json!({ "key": "v", "keyChar": null, "ctrl": ctrl, "alt": false, "shift": false, "meta": false });
        matches!(rig.before("equicord:keydown", &key.to_string()), Some(Verdict::Drop))
    };
    message(FIRST, OTHER, json!({}));
    assert!(!paste(&mut rig, true), "someone else's message");
    message(FIRST, SELF, json!({}));
    assert!(paste(&mut rig, true));
    assert!(!paste(&mut rig, false));
    assert_eq!(rig.last_call("AddAttachments", "editingMessage")[1], CHANNEL);
}

#[test]
fn a_preview_shows_the_files_that_wait_in_the_message_box() {
    let mut rig = Rig::new();
    log_in();
    rig.with_natives("PreviewMessage", "watchDraftUploads");
    assert_eq!(rig.last_call("PreviewMessage", "watchDraftUploads")[1], true);
    rig.after(
        "equicord:draft-uploads",
        &json!({ "channelId": CHANNEL, "count": 1 }).to_string(),
    );
    rig.click(
        "chat_button",
        "PreviewMessage",
        "preview-message",
        json!({ "channelId": CHANNEL }),
    );
    let shown = rig.last_call("PreviewMessage", "sendBotMessage");
    let file = &shown[2]["attachments"][0];
    assert_eq!(file["proxy_url"], "https://upload.libdiscord.invalid/1/7", "{shown}");
    assert_eq!(file["height"], 3);
}
