use super::*;

const ME: &str = "343383572805058560";
const FRIEND: &str = "848339671629299742";
const GROUP: &str = "900000000000000003";

static CALLS: Mutex<Vec<(&str, Value)>> = Mutex::new(Vec::new());

fn calls(name: &str) -> Vec<Value> {
    let mut calls = CALLS.lock().unwrap();
    let taken = calls
        .iter()
        .filter(|(called, _)| *called == name)
        .map(|(_, args)| args.clone())
        .collect();
    calls.retain(|(called, _)| *called != name);
    taken
}

macro_rules! record {
    ($($name:literal),*) => {{
        CALLS.lock().unwrap().clear();
        $(plugins::natives::register($name, |args| {
            CALLS.lock().unwrap().push(($name, args.clone()));
            Ok(Value::Null)
        });)*
    }};
}

fn sign_in(ready: &Value) {
    crate::api::state::reset();
    crate::api::state::ingest("READY", &ready.to_string());
}

fn answer(rest: fn(&Value) -> Value) {
    crate::api::rest::set_test_mock(Some(move |req: &Value| {
        let text = rest(req).to_string();
        Ok(crate::api::rest::Response {
            status: 200,
            headers: std::collections::BTreeMap::new(),
            bytes: text.as_bytes().to_vec(),
            text,
        })
    }));
}

fn search(rig: &mut Rig, url: &str, body: Value) -> Option<Value> {
    let request = json!({ "method": "GET", "url": url, "body": body }).to_string();
    match rig.before("equicord:rest-before", &request) {
        Some(Verdict::Replace(json)) => Some(serde_json::from_str(&json).unwrap()),
        _ => None,
    }
}

#[test]
fn a_second_unread_dm_keeps_its_notification_and_loses_its_sound() {
    let mut rig = Rig::new();
    sign_in(&json!({ "user": { "id": ME } }));
    played();
    rig.builtin("OnePingPerDM");
    rig.after(
        "READY",
        &json!({
            "user": { "id": ME },
            "private_channels": [
                { "id": "501", "type": 1, "last_message_id": "20" },
                { "id": "502", "type": 1, "last_message_id": "20" },
            ],
            "read_state": { "entries": [{ "id": "501", "last_message_id": "20" }, { "id": "502", "last_message_id": "10" }] },
        })
        .to_string(),
    );
    let volume = |rig: &mut Rig, channel: &str, id: &str| {
        let message =
            json!({ "id": id, "channel_id": channel, "author": { "id": FRIEND }, "content": "hey", "flags": 0 });
        assert!(matches!(
            rig.before("MESSAGE_CREATE", &message.to_string()),
            Some(Verdict::Pass)
        ));
        ask_off_thread(rig, "message1", 0.4).map(|sound| sound.volume)
    };
    assert_ne!(volume(&mut rig, "501", "21"), Some(0.0));
    assert_eq!(volume(&mut rig, "501", "22"), Some(0.0));
    // It was unread before the start, so its ping is long gone.
    assert_eq!(volume(&mut rig, "502", "23"), Some(0.0));
    rig.after("MESSAGE_ACK", r#"{"channel_id":"501"}"#);
    assert_ne!(volume(&mut rig, "501", "24"), Some(0.0));
    assert_eq!(volume(&mut rig, "501", "25"), Some(0.0));
    let other = ask_off_thread(&mut rig, "call_ringing", 0.4);
    assert!(other.is_none_or(|sound| sound.volume > 0.0));
    rig.disable("OnePingPerDM");
    crate::api::state::reset();
}

#[test]
fn better_search_moves_its_filters_out_of_the_text() {
    let mut rig = Rig::new();
    rig.builtin("BetterSearch");
    let url = |request: Value| request["url"].as_str().unwrap().to_owned();
    let found = search(
        &mut rig,
        "/guilds/1/messages/search?content=hello%20embedType%3A%20image%20slop%3A5&offset=0",
        Value::Null,
    );
    let found = url(found.expect("a rewritten search"));
    assert!(found.contains("content=hello&"), "{found}");
    assert!(
        found.contains("embed_type=image") && found.contains("slop=5"),
        "{found}"
    );
    let untouched = "/guilds/1/messages/search?content=slop%3A999%20https%3A%2F%2Fa.b";
    for untouched in [untouched, "/channels/1/messages?content=slop%3A5"] {
        if let Some(request) = search(&mut rig, untouched, Value::Null) {
            assert_eq!(url(request), untouched);
        }
    }
    let tabs = search(
        &mut rig,
        "/users/@me/messages/search/tabs",
        json!({ "tabs": { "messages": { "content": "mentionEveryone:true" } } }),
    )
    .expect("a rewritten tab");
    assert_eq!(tabs["body"]["tabs"]["messages"], json!({ "mention_everyone": true }));
    rig.disable("BetterSearch");
}

#[test]
fn an_unignored_activity_comes_back_without_waiting_for_the_game() {
    let mut rig = Rig::new();
    sign_in(&json!({ "user": { "id": ME } }));
    settings_model::set("plugins.IgnoreActivities.ignorePlaying", true);
    rig.builtin("IgnoreActivities");
    let sent = json!({ "op": 3, "name": "PRESENCE_UPDATE", "d": { "status": "online", "activities": [{ "name": "Chess", "type": 0 }] } });
    let Some(Verdict::Replace(out)) = rig.before("equicord:out:PRESENCE_UPDATE", &sent.to_string()) else {
        panic!("the game was not removed");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["d"]["activities"],
        json!([])
    );
    crate::api::gateway::drain_queued_sends();
    settings_model::set("plugins.IgnoreActivities.ignorePlaying", false);
    rig.engine
        .handle(Task::Setting("plugins.IgnoreActivities.ignorePlaying".to_owned()));
    rig.pump();
    let sent = crate::api::gateway::drain_queued_sends();
    assert!(sent.iter().any(|frame| frame.contains("Chess")), "{sent:?}");
    rig.disable("IgnoreActivities");
    crate::api::state::reset();
}

#[test]
fn a_voice_indicator_lists_who_is_there_and_opens_or_joins_the_channel() {
    let mut rig = Rig::new();
    record!("openChannel", "showToast");
    let guild = json!({
        "id": "77", "name": "Lab", "owner_id": ME,
        "roles": [{ "id": "77", "permissions": "8" }],
        "channels": [{ "id": "88", "guild_id": "77", "name": "Lounge", "type": 2 }],
        "voice_states": [{ "user_id": FRIEND, "guild_id": "77", "channel_id": "88", "self_mute": true }],
    });
    sign_in(&json!({ "user": { "id": ME }, "users": [{ "id": FRIEND, "username": "thororen" }], "guilds": [guild] }));
    rig.builtin("UserVoiceShow");
    let user: u64 = FRIEND.parse().unwrap();
    crate::plugin_api::nickname_icons::test_icons(user);
    rig.pump();
    let icons = crate::plugin_api::nickname_icons::test_icons(user);
    let (_, _, node) = icons
        .iter()
        .find(|(owner, _, _)| owner == "UserVoiceShow")
        .expect("an icon by the name");
    assert_valid_ui_node(node, "UserVoiceShow nickname icon");
    assert_eq!(node["icon"], "icons/MicrophoneSlash.svg");
    let tooltip = node["tooltip"].as_str().unwrap();
    assert!(
        tooltip.contains("#Lounge (Lab)") && tooltip.contains("thororen"),
        "{tooltip}"
    );

    crate::api::gateway::drain_queued_sends();
    let action = json!({ "action": node["action"] });
    rig.click("nickname_icon", "UserVoiceShow", "UserVoiceShow", action.clone());
    rig.click("nickname_icon", "UserVoiceShow", "UserVoiceShow", action);
    let sent = crate::api::gateway::drain_queued_sends();
    let joins: Vec<Value> = sent.iter().map(|frame| serde_json::from_str(frame).unwrap()).collect();
    assert_eq!(joins.len(), 1, "{sent:?}");
    assert_eq!(
        (&joins[0]["op"], &joins[0]["d"]["channel_id"]),
        (&json!(4), &json!("88"))
    );
    assert!(calls("openChannel").is_empty());
    rig.disable("UserVoiceShow");
    crate::api::state::reset();
}

#[test]
fn the_call_timer_shows_while_in_a_channel_and_counts_from_when_it_was_joined() {
    let mut rig = Rig::new();
    sign_in(&json!({ "user": { "id": ME } }));
    rig.builtin("CallTimer");
    let timer = || {
        crate::plugin_api::extensions::visible_for_slot("user_area")
            .into_iter()
            .find(|entry| entry.owner == "CallTimer")
            .map(|entry| entry.meta["node"]["text"].as_str().unwrap().to_owned())
    };
    assert_eq!(timer(), None);
    let join = |rig: &mut Rig, state: Value| {
        crate::api::state::ingest("VOICE_STATE_UPDATE", &state.to_string());
        rig.after("VOICE_STATE_UPDATE", &state.to_string());
        rig.pump();
    };
    join(&mut rig, json!({ "user_id": ME, "channel_id": "88" }));
    assert_eq!(timer().as_deref(), Some("00:00"));
    join(&mut rig, json!({ "user_id": ME, "channel_id": null }));
    assert_eq!(timer(), None);

    let hour_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 3600;
    join(
        &mut rig,
        json!({ "user_id": FRIEND, "channel_id": "88", "connected_at": hour_ago }),
    );
    use crate::plugin_api::profile_sections::test_sections;
    let user: u64 = FRIEND.parse().unwrap();
    test_sections(user, false);
    rig.pump();
    let shown = test_sections(user, false);
    let (_, _, node, _) = shown
        .iter()
        .find(|(owner, ..)| owner == "CallTimer")
        .expect("a profile line");
    assert!(node.to_string().contains("In voice for 01:00:0"), "{node}");
    rig.disable("CallTimer");
    crate::api::state::reset();
}

#[test]
fn sessions_are_listed_with_their_time_and_take_a_name() {
    let mut rig = Rig::new();
    sign_in(&json!({ "user": { "id": ME } }));
    answer(|req| {
        if req["path"].as_str().unwrap_or_default().contains("/auth/sessions") {
            json!({ "user_sessions": [{
                "id_hash": "abc",
                "approx_last_used_time": "2026-01-02T03:04:05Z",
                "client_info": { "os": "Linux", "platform": "Firefox", "location": "Oslo" },
            }] })
        } else {
            json!({})
        }
    });
    rig.builtin("BetterSessions");
    rig.pump();
    let page = rig.render_ui("BetterSessions", "sessions").unwrap();
    assert_valid_ui_node(&page, "BetterSessions.sessions");
    let page = page.to_string();
    assert!(
        page.contains("Linux · Firefox") && page.contains("Oslo") && page.contains("NEW"),
        "{page}"
    );
    rig.ui_action("BetterSessions", "sessions", "rename:abc", Some("Laptop"));
    let page = rig.render_ui("BetterSessions", "sessions").unwrap().to_string();
    assert!(page.contains("Laptop*") && !page.contains("NEW"), "{page}");
    crate::plugin_api::notifications::clear_log();
    rig.disable("BetterSessions");
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

#[test]
fn implicit_relationships_lists_loaded_strangers_by_affinity() {
    let mut rig = Rig::new();
    crate::plugin_api::extensions::clear_active_channel();
    record!("openUserProfile");
    const STRANGER: &str = "900000000000000001";
    const NEARER: &str = "900000000000000002";
    sign_in(&json!({
        "user": { "id": ME },
        "users": [
            { "id": FRIEND, "username": "thororen" },
            { "id": STRANGER, "username": "far" },
            { "id": NEARER, "username": "near" },
        ],
        "relationships": [{ "id": FRIEND, "type": 1 }],
    }));
    answer(|_| {
        json!({ "user_affinities": [
            { "user_id": FRIEND, "affinity": 0.9 },
            { "user_id": STRANGER, "affinity": 0.1 },
            { "user_id": NEARER, "affinity": 0.5 },
            { "user_id": GROUP, "affinity": 0.4 },
        ] })
    });
    rig.builtin("ImplicitRelationships");
    rig.pump();
    let button = crate::plugin_api::extensions::visible_for_slot("header_bar")
        .into_iter()
        .find(|entry| entry.owner == "ImplicitRelationships")
        .expect("the title bar button");
    rig.click("header_bar", "ImplicitRelationships", &button.id, json!({}));
    rig.pump();
    let opened = crate::components::plugin_modal::OPENED
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("the list");
    let text = opened.to_string();
    assert!(!text.contains("thororen") && text.contains("1 more person"), "{text}");
    assert!(text.find("near").unwrap() < text.find("far").unwrap(), "{text}");
    rig.disable("ImplicitRelationships");
    crate::api::rest::clear_test_mock();
    crate::api::state::reset();
}

#[test]
fn the_server_tooltip_gets_the_counts_and_loses_them_when_turned_off() {
    let mut rig = Rig::new();
    record!("setServerTooltipCounts");
    sign_in(&json!({
        "user": { "id": ME },
        "guilds": [{ "id": "77", "name": "Lab", "member_count": 1200, "approximate_presence_count": 40 }],
    }));
    rig.builtin("MemberCount");
    rig.pump();
    let shown = calls("setServerTooltipCounts");
    assert!(
        shown
            .iter()
            .any(|args| args[0] == "77" && args[2].as_str().is_some_and(|total| total.contains("Members"))),
        "{shown:?}"
    );
    rig.disable("MemberCount");
    assert_eq!(calls("setServerTooltipCounts").last().unwrap()[0], Value::Null);
    crate::api::state::reset();
}

#[test]
fn hidden_things_no_longer_hands_out_manage_server() {
    let mut rig = Rig::new();
    rig.builtin("ShowHiddenThings");
    let guild = json!({ "id": "77", "roles": [{ "id": "77", "permissions": "0" }] });
    let Some(Verdict::Replace(out)) = rig.before("GUILD_CREATE", &guild.to_string()) else {
        panic!("the roles were left alone");
    };
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["roles"][0]["permissions"],
        (1u64 << 40).to_string()
    );
    rig.disable("ShowHiddenThings");
}

#[test]
fn the_account_menu_offers_the_other_profile() {
    let mut rig = Rig::new();
    record!("openUserProfile");
    sign_in(&json!({ "user": { "id": ME } }));
    rig.builtin("AccountPanelServerProfile");
    let menu = json!({ "navId": "account", "navIds": ["account"], "children": [[{ "id": "native", "native": 0 }]] });
    let Some(Verdict::Replace(data)) = rig.before("equicord:context-menu-patch", &menu.to_string()) else {
        panic!("the menu got no rows");
    };
    assert!(data.contains("View Server Profile"), "{data}");
    // No server is open, so there is no server profile to show.
    let row = serde_json::from_str::<Value>(&data).unwrap()["children"][1][0].clone();
    assert_eq!(row["disabled"], true, "{row}");
    settings_model::set("plugins.AccountPanelServerProfile.prioritizeServerProfile", true);
    let Some(Verdict::Replace(data)) = rig.before("equicord:context-menu-patch", &menu.to_string()) else {
        panic!("the menu got no rows");
    };
    assert!(data.contains("View Account Profile"), "{data}");
    settings_model::set("plugins.AccountPanelServerProfile.prioritizeServerProfile", false);
    rig.disable("AccountPanelServerProfile");
    crate::api::state::reset();
}

#[test]
fn pinned_dms_are_handed_to_the_list_and_taken_back_when_turned_off() {
    let mut rig = Rig::new();
    record!("setDmListLayout");
    sign_in(&json!({
        "user": { "id": ME },
        "private_channels": [{ "id": "501", "type": 1, "recipient_ids": [FRIEND] }],
    }));
    let categories =
        json!({ ME: [{ "id": "c", "name": "Close", "color": 1, "collapsed": true, "channels": ["501"] }] });
    settings_model::put("plugins.PinDMs.userBasedCategoryList", categories);
    rig.builtin("PinDMs");
    rig.pump();
    let layout = calls("setDmListLayout").pop().expect("a layout")[0].clone();
    assert_eq!(layout["groups"][0]["channels"], json!(["501"]));
    assert_eq!(layout["groups"][0]["collapsed"], true);
    rig.disable("PinDMs");
    assert_eq!(calls("setDmListLayout").pop().unwrap()[0], Value::Null);
    settings_model::put("plugins.PinDMs.userBasedCategoryList", json!({}));
    crate::api::state::reset();
}

#[test]
fn the_idle_time_follows_the_slider_and_goes_back_when_turned_off() {
    let mut rig = Rig::new();
    record!("setIdleTimeout");
    settings_model::put("plugins.CustomIdle.idleTimeout", json!(25));
    rig.builtin("CustomIdle");
    assert_eq!(calls("setIdleTimeout").pop().unwrap()[0], json!(25 * 60_000));
    settings_model::put("plugins.CustomIdle.idleTimeout", json!(10));
    rig.disable("CustomIdle");
    assert_eq!(calls("setIdleTimeout").pop().unwrap()[0], Value::Null);
}

#[test]
fn mutual_groups_show_their_icon() {
    let mut rig = Rig::new();
    sign_in(&json!({
        "user": { "id": ME },
        "users": [{ "id": FRIEND, "username": "thororen" }],
        "private_channels": [{ "id": GROUP, "type": 3, "name": "Chess", "icon": "abc", "recipient_ids": [FRIEND] }],
    }));
    rig.builtin("MutualGroupDMs");
    use crate::plugin_api::profile_sections::test_sections;
    let user: u64 = FRIEND.parse().unwrap();
    test_sections(user, false);
    rig.pump();
    let shown = test_sections(user, false);
    let text = format!("{shown:?}");
    assert!(
        text.contains(&format!("channel-icons/{GROUP}/abc.webp")) && text.contains("Chess"),
        "{text}"
    );
    rig.disable("MutualGroupDMs");
    crate::api::state::reset();
}

#[test]
fn a_hidden_channel_is_dimmed_in_the_list_and_opens_a_lock_screen() {
    const HIDDEN: &str = "900000000000000011";
    const VOICE: &str = "900000000000000012";
    let mut rig = Rig::new();
    record!("setChannelLooks");
    crate::api::state::reset();
    settings_model::put("plugins.ShowHiddenChannels.channelStyle", json!(1));
    settings_model::put("plugins.ShowHiddenChannels.showMode", json!(2));
    rig.builtin("ShowHiddenChannels");
    let denied = json!([{ "id": "77", "type": 0, "allow": "0", "deny": "1024" }]);
    let ready = json!({
        "user": { "id": ME, "username": "prism" },
        "merged_members": [[{ "user_id": ME, "roles": [] }]],
        "guilds": [{
            "id": "77",
            "owner_id": FRIEND,
            "roles": [{ "id": "77", "permissions": "1049600" }, { "id": "88", "permissions": "0" }],
            "channels": [
                { "id": HIDDEN, "type": 0, "name": "staff", "topic": "About staff", "permission_overwrites": denied.clone() },
                { "id": VOICE, "type": 2, "name": "No Access", "flags": 131072, "permission_overwrites": denied },
            ],
        }],
    });
    let Some(Verdict::Replace(ready)) = rig.before("READY", &ready.to_string()) else {
        panic!("the channels stay hidden");
    };
    let channels = serde_json::from_str::<Value>(&ready).unwrap()["guilds"][0]["channels"].clone();
    assert_eq!(channels[0]["name"], "staff");
    let own = json!({ "id": ME, "type": 1, "allow": "0", "deny": "1048576" });
    assert_eq!(
        channels[1]["permission_overwrites"][1], own,
        "Phoenix could try to join"
    );
    crate::api::state::ingest("READY", &ready);
    rig.after("READY", &ready);
    rig.engine.fire_all_timers();
    let looks = calls("setChannelLooks").pop().expect("no looks")[0].clone();
    let look = json!({ "dimmed": true, "icon": "icons/EyeSlash.svg", "tooltip": "Hidden Channel" });
    assert_eq!(looks, json!({ HIDDEN: look.clone(), VOICE: look }));

    let select = |rig: &mut Rig, channel: &str| {
        let selected = json!({ "channelId": channel, "guildId": "77" }).to_string();
        rig.after("equicord:channel-select", &selected);
        rig.pump();
        let opened = crate::components::plugin_modal::OPENED.lock().unwrap();
        opened.last().expect("no lock screen").to_string()
    };
    let text = select(&mut rig, HIDDEN);
    assert!(
        text.contains("About staff") && text.contains("You don't have access to this text channel."),
        "{text}"
    );
    let text = select(&mut rig, VOICE);
    assert!(
        text.contains("Discord hides its name") && text.contains("Nobody is connected"),
        "{text}"
    );
    let staff = json!([{ "id": "88", "type": 0, "allow": "1024", "deny": "0" }, { "id": "77", "type": 0, "allow": "0", "deny": "1024" }]);
    let updated = json!({ "id": HIDDEN, "guild_id": "77", "type": 0, "name": "staff", "permission_overwrites": staff });
    rig.before("CHANNEL_UPDATE", &updated.to_string());
    let member = json!({ "guild_id": "77", "user": { "id": ME }, "roles": ["88"] }).to_string();
    crate::api::state::ingest("GUILD_MEMBER_UPDATE", &member);
    rig.after("GUILD_MEMBER_UPDATE", &member);
    rig.engine.fire_all_timers();
    let looks = calls("setChannelLooks").pop().expect("no looks")[0].clone();
    assert_eq!(
        looks.as_object().unwrap().keys().collect::<Vec<_>>(),
        [VOICE],
        "a channel a new role opens still looks hidden"
    );
    settings_model::put("plugins.ShowHiddenChannels.channelStyle", json!(0));
    settings_model::put("plugins.ShowHiddenChannels.showMode", json!(0));
    rig.disable("ShowHiddenChannels");
    assert_eq!(calls("setChannelLooks").pop().unwrap()[0], Value::Null);
    crate::api::state::reset();
}

#[test]
fn a_pin_category_is_closed_by_a_click_on_its_header_row() {
    let mut rig = Rig::new();
    record!("setDmListLayout", "drawsDmHeaders");
    sign_in(&json!({
        "user": { "id": ME },
        "private_channels": [{ "id": "501", "type": 1, "recipient_ids": [FRIEND] }],
    }));
    let categories = json!({ ME: [
        { "id": "c", "name": "Close", "color": 255, "channels": ["501"] },
        { "id": "e", "name": "Empty", "color": 0, "channels": [] },
    ] });
    settings_model::put("plugins.PinDMs.userBasedCategoryList", categories);
    rig.builtin("PinDMs");
    rig.pump();
    let layout = calls("setDmListLayout").pop().expect("a layout")[0].clone();
    let group = json!({ "channels": ["501"], "collapsed": false, "name": "Close", "color": "#0000ff" });
    assert_eq!(layout["groups"][0], group);
    assert_eq!(layout["others"], json!({ "name": "Direct Messages", "closes": false }));
    rig.after("equicord:dm-header", &json!({ "group": 0, "button": 0 }).to_string());
    let layout = calls("setDmListLayout").pop().expect("a layout")[0].clone();
    assert_eq!(layout["groups"][0]["collapsed"], true);
    // The DMs in no category only close when the setting lets them.
    rig.after("equicord:dm-header", &json!({ "group": 2, "button": 0 }).to_string());
    assert!(calls("setDmListLayout").is_empty());
    rig.after("equicord:dm-header", &json!({ "group": 1, "button": 2 }).to_string());
    rig.pump();
    let dialog = crate::components::plugin_modal::OPENED
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .to_string();
    assert!(
        dialog.contains("Move Up") && !dialog.contains("Move Down"),
        "an empty category cannot be moved: {dialog}"
    );
    rig.disable("PinDMs");
    settings_model::put("plugins.PinDMs.userBasedCategoryList", json!({}));
    crate::api::state::reset();
}

#[test]
fn friend_requests_show_when_they_came() {
    let mut rig = Rig::new();
    record!("setFriendDates");
    settings_model::set("plugins.SortFriends.showDates", true);
    rig.builtin("SortFriends");
    let ready = json!({ "relationships": [
        { "id": FRIEND, "type": 1 },
        { "id": GROUP, "type": 3, "since": "2024-05-06T12:00:00Z" },
    ] });
    rig.after("READY", &ready.to_string());
    assert_eq!(calls("setFriendDates").pop().unwrap()[0], json!({ GROUP: "5/6/2024" }));
    rig.after("RELATIONSHIP_REMOVE", &json!({ "id": GROUP, "type": 3 }).to_string());
    assert_eq!(calls("setFriendDates").pop().unwrap()[0], json!({}));
    let befriended = json!({ "relationships": [{ "id": GROUP, "type": 1 }] }).to_string();
    crate::api::state::ingest("READY", &befriended);
    let request = json!({ "id": GROUP, "type": 3, "since": "2024-05-06T12:00:00Z" });
    rig.after("RELATIONSHIP_ADD", &request.to_string());
    assert_eq!(
        calls("setFriendDates").pop().unwrap()[0],
        json!({}),
        "a friend has the date of an old request"
    );
    crate::api::state::reset();
    settings_model::set("plugins.SortFriends.showDates", false);
    rig.disable("SortFriends");
    assert_eq!(calls("setFriendDates").pop().unwrap()[0], Value::Null);
}
