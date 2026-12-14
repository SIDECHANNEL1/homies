//! Unit tests for alias resolution, canonical conversation keys, and legacy-key migration.

use homies_hermes::SessionListRow;

use super::*;
use crate::message_merge::build_optimistic_message;

const INSTANCE: &str = "inst-7f3a";

fn gateway(instance: Option<&str>, connected: bool, authority: bool) -> GatewayRuntimeState {
    GatewayRuntimeState {
        instance_id: instance.map(str::to_string),
        profile_id: instance.map(|_| "default".to_string()),
        connected,
        session_authority: authority,
        ..Default::default()
    }
}

/// `local` and `yumeko` are aliases of one backend; `other` is a different instance.
fn aliased_state() -> AppState {
    let mut st = AppState::new(false);
    st.gateways
        .insert("local".into(), gateway(Some(INSTANCE), true, true));
    st.gateways
        .insert("yumeko".into(), gateway(Some(INSTANCE), true, true));
    st.gateways
        .insert("other".into(), gateway(Some("inst-other"), true, true));
    st
}

fn session(id: &str, title: &str) -> SessionListRow {
    SessionListRow {
        session_id: id.to_string(),
        title: title.to_string(),
        ..Default::default()
    }
}

#[test]
fn canonical_gateway_is_the_requested_one_when_identity_is_unknown() {
    let mut gateways = Gateways::new();
    gateways.insert("a".into(), gateway(None, true, true));
    gateways.insert("b".into(), gateway(None, true, true));
    assert_eq!(canonical_gateway_id(&gateways, "b"), "b");
    assert_eq!(canonical_gateway_id(&gateways, "missing"), "missing");
    assert_eq!(direct_conversation_key(&gateways, "b", "s1"), "dm:b:s1");
    assert!(!same_backend(&gateways, "a", "b"));
    assert!(same_backend(&gateways, "a", "a"));
}

#[test]
fn canonical_gateway_prefers_connected_authority_then_connected_then_requested() {
    let mut gateways = Gateways::new();
    gateways.insert("a-legacy".into(), gateway(Some(INSTANCE), true, false));
    gateways.insert("b-authority".into(), gateway(Some(INSTANCE), true, true));
    gateways.insert("c-offline".into(), gateway(Some(INSTANCE), false, true));
    for requested in ["a-legacy", "b-authority", "c-offline"] {
        assert_eq!(canonical_gateway_id(&gateways, requested), "b-authority");
    }

    gateways.get_mut("b-authority").unwrap().connected = false;
    assert_eq!(canonical_gateway_id(&gateways, "c-offline"), "a-legacy");

    gateways.get_mut("a-legacy").unwrap().connected = false;
    assert_eq!(canonical_gateway_id(&gateways, "c-offline"), "c-offline");
}

#[test]
fn canonical_gateway_breaks_ties_by_loopback_then_id() {
    let st = aliased_state();
    assert_eq!(canonical_gateway_id(&st.gateways, "yumeko"), "local");

    let mut gateways = st.gateways.clone();
    gateways.get_mut("yumeko").unwrap().loopback = true;
    assert_eq!(canonical_gateway_id(&gateways, "local"), "yumeko");
    // Profile differences do not split one backend; identity is the Hermes instance.
    gateways.get_mut("local").unwrap().profile_id = Some("work".into());
    assert_eq!(canonical_gateway_id(&gateways, "local"), "yumeko");
}

#[test]
fn offline_alias_keeps_last_known_identity() {
    let mut gateways = Gateways::new();
    gateways.insert("local".into(), gateway(Some(INSTANCE), true, true));
    let mut offline = gateway(None, false, false);
    offline.last_known_instance_id = Some(INSTANCE.into());
    gateways.insert("yumeko".into(), offline);

    assert!(same_backend(&gateways, "local", "yumeko"));
    let key = format!("dm:{INSTANCE}:s1");
    assert_eq!(direct_conversation_key(&gateways, "yumeko", "s1"), key);
    assert_eq!(canonical_gateway_id(&gateways, "yumeko"), "local");
}

#[test]
fn aliases_share_one_canonical_conversation_key() {
    let st = aliased_state();
    let key = format!("dm:{INSTANCE}:s1");
    assert_eq!(direct_conversation_key(&st.gateways, "local", "s1"), key);
    assert_eq!(direct_conversation_key(&st.gateways, "yumeko", "s1"), key);
    assert_ne!(direct_conversation_key(&st.gateways, "other", "s1"), key);
}

#[test]
fn two_aliases_reporting_one_session_create_one_chat() {
    let mut st = aliased_state();
    st.ingest_sessions("yumeko", "Yumeko", vec![session("s1", "Plans")], None);
    st.ingest_sessions("local", "Local", vec![session("s1", "Plans")], None);
    st.ingest_sessions("other", "Other", vec![session("s1", "Elsewhere")], None);

    assert_eq!(st.direct_chats.len(), 2);
    let chat = &st.direct_chats[&format!("dm:{INSTANCE}:s1")];
    assert_eq!(chat.gateway_id, "local");
    assert_eq!(chat.session_id, "s1");
    assert_eq!(st.direct_chats["dm:inst-other:s1"].title, "Elsewhere");
    // Ids the UI may still hold resolve to the one canonical chat.
    assert_eq!(st.resolve_direct_id("dm:yumeko:s1"), chat.conversation_id);
    assert_eq!(st.resolve_direct_id("dm:local:s1"), chat.conversation_id);
    assert_eq!(st.resolve_direct_id("room:r1"), "room:r1");
}

#[test]
fn legacy_alias_records_merge_into_the_canonical_chat() {
    let mut st = aliased_state();
    let canonical = format!("dm:{INSTANCE}:s1");
    for (alias, text, sub) in [
        ("local", "from local", "sub-a"),
        ("yumeko", "from yumeko", "sub-b"),
    ] {
        let legacy = format!("dm:{alias}:s1");
        let mut chat = DirectChatRecord::new(&legacy, alias, "s1", "Old");
        chat.messages.push(build_optimistic_message(
            &legacy,
            text,
            sub,
            1,
            100,
            Vec::new(),
        ));
        chat.last_preview = Some(text.to_string());
        st.direct_chats.insert(legacy, chat);
    }
    st.prefs.insert(
        "dm:yumeko:s1".into(),
        ConversationPref {
            conversation_id: "dm:yumeko:s1".into(),
            is_pinned: true,
            is_archived: false,
        },
    );
    st.drafts_text
        .insert("dm:local:s1".into(), "half-typed".into());
    st.open_conversation_id = Some("dm:yumeko:s1".into());

    let migrations = st.ingest_sessions("local", "Local", vec![session("s1", "Plans")], None);

    assert_eq!(st.direct_chats.len(), 1);
    let chat = &st.direct_chats[&canonical];
    assert_eq!(chat.title, "Plans");
    assert_eq!(chat.messages.len(), 2);
    assert!(chat.messages.iter().all(|m| m.conversation_id == canonical));
    assert!(chat.last_preview.is_some());
    assert!(st.prefs[&canonical].is_pinned);
    assert_eq!(st.prefs[&canonical].conversation_id, canonical);
    assert_eq!(st.drafts_text[&canonical], "half-typed");
    assert_eq!(st.open_conversation_id.as_deref(), Some(canonical.as_str()));
    assert!(!st.prefs.contains_key("dm:yumeko:s1"));
    assert!(!st.drafts_text.contains_key("dm:local:s1"));
    let mut moved: Vec<&str> = migrations.iter().map(|m| m.from.as_str()).collect();
    moved.sort_unstable();
    assert_eq!(moved, ["dm:local:s1", "dm:yumeko:s1"]);
    assert!(migrations.iter().all(|m| m.to == canonical));

    // A second sync from the other alias changes nothing.
    assert!(st
        .ingest_sessions("yumeko", "Yumeko", vec![session("s1", "Plans")], None)
        .is_empty());
    assert_eq!(st.direct_chats[&canonical].messages.len(), 2);
}

#[test]
fn events_find_the_chat_through_any_alias_but_never_across_instances() {
    let mut st = aliased_state();
    st.ingest_sessions("local", "Local", vec![session("s1", "Plans")], None);
    let canonical = format!("dm:{INSTANCE}:s1");
    st.direct_chats
        .get_mut(&canonical)
        .unwrap()
        .runtime_session_id = Some("live-9".into());

    for (gateway, sid) in [("local", "s1"), ("yumeko", "s1"), ("yumeko", "live-9")] {
        let found = find_direct_chat_mut(&mut st, gateway, sid).map(|c| c.conversation_id.clone());
        assert_eq!(
            found.as_deref(),
            Some(canonical.as_str()),
            "{gateway}/{sid}"
        );
    }
    assert!(find_direct_chat_mut(&mut st, "other", "s1").is_none());
    assert!(find_direct_chat_mut(&mut st, "other", "live-9").is_none());
    assert!(find_direct_chat_mut(&mut st, "local", "unknown").is_none());
}

#[test]
fn stream_events_are_taken_from_the_io_alias_only_while_it_is_connected() {
    let mut st = aliased_state();
    st.ingest_sessions("local", "Local", vec![session("s1", "Plans")], None);
    let chat = st.direct_chats[&format!("dm:{INSTANCE}:s1")].clone();
    assert!(accepts_stream_from(&st.gateways, &chat, "local"));
    assert!(!accepts_stream_from(&st.gateways, &chat, "yumeko"));

    st.gateways.get_mut("local").unwrap().connected = false;
    assert!(accepts_stream_from(&st.gateways, &chat, "yumeko"));
}

#[test]
fn io_alias_follows_the_canonical_gateway_and_asks_for_a_resubscribe() {
    let mut st = aliased_state();
    let canonical = format!("dm:{INSTANCE}:s1");
    st.ingest_sessions("local", "Local", vec![session("s1", "Plans")], None);
    st.direct_chats
        .get_mut(&canonical)
        .unwrap()
        .runtime_session_id = Some("live-9".into());

    st.gateways.get_mut("local").unwrap().connected = false;
    st.ingest_sessions("yumeko", "Yumeko", vec![session("s1", "Plans")], None);
    let chat = &st.direct_chats[&canonical];
    assert_eq!(chat.gateway_id, "yumeko");
    assert!(chat.runtime_session_id.is_none());
    assert!(chat.needs_resubscribe);
}

#[test]
fn removing_an_alias_keeps_chats_reachable_through_the_other() {
    let mut st = aliased_state();
    let canonical = format!("dm:{INSTANCE}:s1");
    st.ingest_sessions("local", "Local", vec![session("s1", "Plans")], None);
    st.ingest_sessions("other", "Other", vec![session("s2", "Elsewhere")], None);

    st.release_gateway_chats("local");
    st.gateways.remove("local");
    assert_eq!(st.direct_chats[&canonical].gateway_id, "yumeko");

    st.release_gateway_chats("other");
    st.gateways.remove("other");
    assert!(!st.direct_chats.contains_key("dm:inst-other:s2"));
    assert_eq!(st.direct_chats.len(), 1);
}

#[test]
fn session_row_decides_whether_a_turn_is_still_running() {
    let mut st = aliased_state();
    st.ingest_sessions("local", "Local", vec![session("s1", "Chat")], None);
    let key = direct_conversation_key(&st.gateways, "local", "s1");
    {
        let chat = st.direct_chats.get_mut(&key).unwrap();
        chat.running = true;
        chat.run_id = Some("run-1".into());
        chat.streaming_thinking = "hmm".into();
        chat.streaming_text = "half an answer".into();
    }

    // A row that still runs keeps the open turn untouched.
    let mut running = session("s1", "Chat");
    running.running = true;
    st.ingest_sessions("local", "Local", vec![running.clone()], None);
    assert!(st.direct_chats[&key].running);
    assert_eq!(st.direct_chats[&key].streaming_text, "half an answer");

    // An idle row ends the turn and keeps what was streamed as a message.
    for _ in 0..2 {
        st.ingest_sessions("local", "Local", vec![session("s1", "Chat")], None);
        let chat = &st.direct_chats[&key];
        assert!(!chat.running);
        assert!(chat.streaming_text.is_empty() && chat.streaming_thinking.is_empty());
        assert_eq!(chat.last_completed_run.as_deref(), Some("run-1"));
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].text, "half an answer");
    }

    // The sync stays the authority: a row that runs again reopens the chat.
    st.ingest_sessions("local", "Local", vec![running], None);
    assert!(st.direct_chats[&key].running);

    // A turn that began a moment ago is not ended by a list fetched before it started.
    st.direct_chats.get_mut(&key).unwrap().updated_at = crate::turn_complete::unix_now();
    st.ingest_sessions("local", "Local", vec![session("s1", "Chat")], None);
    assert!(st.direct_chats[&key].running);
}

fn profile_info(name: &str) -> homies_hermes::ProfileInfo {
    homies_hermes::ProfileInfo {
        name: name.into(),
        display_name: None,
        active: false,
        model: None,
        has_avatar: false,
        description: String::new(),
        bot_title: None,
        ui_meta: None,
        ui_meta_revisions: None,
        extra: Default::default(),
    }
}

fn discovered(durable: &str, runtime: &str, profile: Option<&str>) -> DiscoveredSession {
    DiscoveredSession {
        row: SessionListRow {
            session_id: runtime.into(),
            resolved_id: Some(durable.into()),
            title: "Chat".into(),
            ..Default::default()
        },
        profile: profile.map(str::to_string),
        runtime_session_id: Some(runtime.into()),
    }
}

#[test]
fn discovery_overwrite_of_a_resumed_binding_requires_resubscribe() {
    let mut st = aliased_state();
    let key = format!("dm:{INSTANCE}:dur-1");
    st.ingest_discovered_sessions("local", vec![discovered("dur-1", "rt-1", None)], None);
    {
        let chat = st.direct_chats.get_mut(&key).unwrap();
        assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-1"));
        // Simulate a concurrent resume installing a fresh binding, already subscribed.
        chat.runtime_session_id = Some("rt-resumed".into());
        chat.needs_resubscribe = false;
    }
    // A stale discovery pass regresses the binding to the listed runtime id; the
    // subscription flag must not stay clear, or sends would use the stale binding.
    st.ingest_discovered_sessions("local", vec![discovered("dur-1", "rt-1", None)], None);
    let chat = &st.direct_chats[&key];
    assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-1"));
    assert!(chat.needs_resubscribe);
}

#[test]
fn unscoped_row_does_not_bind_runtime_on_multi_profile_gateway() {
    let mut st = aliased_state();
    st.gateways.get_mut("local").unwrap().profiles =
        vec![profile_info("default"), profile_info("work")];
    let key = format!("dm:{INSTANCE}:dur-1");
    st.ingest_discovered_sessions(
        "local",
        vec![discovered("dur-1", "rt-work", Some("work"))],
        None,
    );
    assert_eq!(
        st.direct_chats[&key].runtime_session_id.as_deref(),
        Some("rt-work")
    );
    // An unscoped row carrying a different runtime id must not rebind a chat whose
    // profile is already known on a multi-profile gateway.
    st.ingest_discovered_sessions("local", vec![discovered("dur-1", "rt-other", None)], None);
    let chat = &st.direct_chats[&key];
    assert_eq!(chat.profile.as_deref(), Some("work"));
    assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-work"));
}
