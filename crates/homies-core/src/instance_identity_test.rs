//! Unit tests for alias resolution, canonical conversation keys, and legacy-key migration.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, FleetRegistry, GatewayCredentials, GatewayHttpClient,
    IncomingFrame, RpcResponse, SessionListRow, WsAuth,
};
use homies_security::{MasterKey, MemoryKeyStore};
use serde_json::json;
use tempfile::tempdir;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::timeout;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::dto::{ConversationKind, CoreCommand, CoreEvent, RoomTransportKind};
use crate::engine::ConnectedGateway;
use crate::message_merge::build_optimistic_message;
use crate::room_aggregator::UnifiedRoomState;
use crate::state_views::build_direct_summary;
use crate::store::LocalIndexStore;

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

#[test]
fn direct_summary_lists_unique_sorted_aliases_and_preserves_ownership() {
    let mut st = aliased_state();
    st.gateways.get_mut("local").unwrap().loopback = true;
    let mut offline = gateway(None, false, false);
    offline.last_known_instance_id = Some(INSTANCE.into());
    st.gateways.insert("offline-alias".into(), offline);
    st.gateways
        .insert("unknown-a".into(), gateway(None, true, true));
    st.gateways
        .insert("unknown-b".into(), gateway(None, true, true));

    st.ingest_sessions("yumeko", "Yumeko", vec![session("s1", "Aliased")], None);
    st.ingest_sessions("other", "Other", vec![session("s2", "Distinct")], None);
    let unk_rows = vec![session("s3", "Unknown")];
    st.ingest_sessions("unknown-a", "Unknown A", unk_rows, None);
    st.rooms.push(UnifiedRoomState {
        key: "local::r1".into(),
        room_id: "r1".into(),
        name: "Room".into(),
        authority_gateway_id: Some("local".into()),
        transport: RoomTransportKind::HostRpc,
        primary_gateway_id: "local".into(),
        host_gateway_id: Some("local".into()),
        copy_gateway_id: None,
        copy_link_id: None,
        participating_gateway_ids: vec!["local".into()],
        gateway_labels: vec!["Local".into()],
        subject_mismatch_notice: None,
        is_own_fleet: true,
        members: Vec::new(),
        working: false,
        blocked: false,
        latest_seq: 1,
        updated_at: 10,
        disbanded: false,
    });

    let mut fleet = FleetRegistry::new();
    for (id, label) in [
        ("local", "Local"),
        ("yumeko", "Yumeko"),
        ("offline-alias", "Offline"),
        ("other", "Other"),
        ("unknown-a", "Unknown A"),
        ("unknown-b", "Unknown B"),
    ] {
        let ep = AgentEndpoint::new(id, label, "http://127.0.0.1:9119");
        fleet.upsert(ep).unwrap();
    }

    let snap = st.snapshot(&fleet);
    let find_conv = |id: &str| snap.conversations.iter().find(|c| c.id == id).unwrap();
    let find_gw = |id: &str| snap.gateways.iter().find(|g| g.gateway_id == id).unwrap();

    let aliased = find_conv(&format!("dm:{INSTANCE}:s1"));
    assert_eq!(aliased.kind, ConversationKind::Direct);
    assert_eq!(aliased.gateway_id, "local");
    let expected_aliases = vec!["local", "offline-alias", "yumeko"];
    assert_eq!(aliased.participating_gateway_ids, expected_aliases);

    let distinct = find_conv("dm:inst-other:s2");
    assert_eq!(distinct.gateway_id, "other");
    assert_eq!(distinct.participating_gateway_ids, vec!["other"]);

    let unknown = find_conv("dm:unknown-a:s3");
    assert_eq!(unknown.gateway_id, "unknown-a");
    assert_eq!(unknown.participating_gateway_ids, vec!["unknown-a"]);

    let group = find_conv("room:r1");
    assert_eq!(group.kind, ConversationKind::Group);
    assert_eq!(group.gateway_id, "local");
    assert_eq!(group.participating_gateway_ids, vec!["local"]);

    assert_eq!(find_gw("local").direct_chat_count, 1);
    assert_eq!(find_gw("local").group_count, 1);
    assert_eq!(find_gw("yumeko").direct_chat_count, 0);
    assert_eq!(find_gw("yumeko").group_count, 0);

    let orphan = DirectChatRecord::new("dm:orphan:s9", "orphan", "s9", "Orphan");
    let orphan_summary = build_direct_summary(&orphan, "Orphan".into(), &st);
    assert_eq!(orphan_summary.participating_gateway_ids, vec!["orphan"]);
}

#[test]
fn set_include_hidden_sessions_command_serializes_with_tagged_wire_shape() {
    let on = CoreCommand::SetIncludeHiddenSessions {
        include_hidden: true,
    };
    let expected_on = json!({"command": "set_include_hidden_sessions", "include_hidden": true});
    assert_eq!(serde_json::to_value(&on).unwrap(), expected_on);
    let expected_dbg = "SetIncludeHiddenSessions { include_hidden: true }";
    assert_eq!(format!("{on:?}"), expected_dbg);

    let off_wire = json!({"command": "set_include_hidden_sessions", "include_hidden": false});
    let off: CoreCommand = serde_json::from_value(off_wire).unwrap();
    let expected_off = CoreCommand::SetIncludeHiddenSessions {
        include_hidden: false,
    };
    assert_eq!(off, expected_off);

    let missing = json!({"command": "set_include_hidden_sessions"});
    assert!(serde_json::from_value::<CoreCommand>(missing).is_err());
}

const HTTP_NOT_FOUND: &[u8] =
    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

async fn reject_non_ws_http_if_needed(mut stream: TcpStream) -> Option<TcpStream> {
    let mut head = [0u8; 32];
    if let Ok(n) = stream.peek(&mut head).await {
        let prefix = &head[..n];
        if prefix.starts_with(b"GET /api/ws ") || prefix.starts_with(b"GET /api/ws?") {
            return Some(stream);
        }
        if prefix.starts_with(b"GET /api/") || prefix.starts_with(b"POST /api/") {
            let _ = stream.write_all(HTTP_NOT_FOUND).await;
            let _ = stream.shutdown().await;
            return None;
        }
    }
    Some(stream)
}

fn dashboard_row(id: &str, title: &str, preview: &str, started_at: f64, count: u32) -> Value {
    json!({
        "id": id,
        "title": title,
        "preview": preview,
        "started_at": started_at,
        "source": "cli",
        "message_count": count,
        "_lineage_root_id": id,
    })
}

async fn spawn_hidden_sessions_gateway() -> (String, Arc<Mutex<Vec<bool>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let recorded = Arc::clone(&recorded);
            tokio::spawn(async move {
                let Some(stream) = reject_non_ws_http_if_needed(stream).await else {
                    return;
                };
                let Ok(mut ws) = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                    if let Some(proto) = req.headers().get("sec-websocket-protocol") {
                        if let Ok(val) = proto.to_str() {
                            let first = val.split(',').next().unwrap_or("").trim();
                            if !first.is_empty() {
                                if let Ok(hv) = first.parse() {
                                    resp.headers_mut().insert("sec-websocket-protocol", hv);
                                }
                            }
                        }
                    }
                    Ok(resp)
                })
                .await
                else {
                    return;
                };
                let ready = json!({
                    "jsonrpc": "2.0",
                    "method": "gateway.ready",
                    "params": {"session_authority": true}
                });
                if ws
                    .send(Message::Text(format!("{ready}\n").into()))
                    .await
                    .is_err()
                {
                    return;
                }
                while let Some(Ok(Message::Text(txt))) = ws.next().await {
                    for frame in parse_ndjson_frames(&txt).unwrap() {
                        if let IncomingFrame::ServerRequest(req) = frame {
                            let params = req.params.unwrap_or(Value::Null);
                            let resp = match req.method.as_str() {
                                "profiles.list" | "subagent.list" | "model.options" => {
                                    RpcResponse::ok(req.id, json!([]))
                                }
                                "session.list" => {
                                    let inc = params["include_hidden"].as_bool().unwrap_or(false);
                                    recorded.lock().unwrap().push(inc);
                                    let rows = match (params["scope"].as_str(), inc) {
                                        (Some("stored"), false) => json!([dashboard_row(
                                            "vis-1",
                                            "Visible",
                                            "Visible preview",
                                            1_700_000_100.0,
                                            2,
                                        )]),
                                        (Some("stored"), true) => json!([
                                            dashboard_row(
                                                "vis-1",
                                                "Visible",
                                                "Visible preview",
                                                1_700_000_100.0,
                                                2,
                                            ),
                                            dashboard_row(
                                                "hid-1",
                                                "Hidden",
                                                "Hidden preview",
                                                1_700_000_200.0,
                                                3,
                                            ),
                                        ]),
                                        _ => json!([]),
                                    };
                                    RpcResponse::ok(req.id, rows)
                                }
                                _ => RpcResponse::err(req.id, -32601, "unused", None),
                            };
                            let line = resp.to_ndjson_line().unwrap();
                            let _ = ws.send(Message::Text(line.into())).await;
                        }
                    }
                }
            });
        }
    });

    (format!("http://{addr}"), seen)
}

async fn attach_test_gateway(
    engine: &Arc<HomiesEngine>,
    gateway_id: &str,
    instance_id: &str,
    url: &str,
) {
    let ep = AgentEndpoint::new(gateway_id, "Gateway", url);
    let http = GatewayHttpClient::new(ep.clone(), GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http, &WsAuth::Token(String::new()))
        .await
        .unwrap();
    engine.fleet.lock().unwrap().upsert(ep).unwrap();
    engine.state.write().await.gateways.insert(
        gateway_id.into(),
        GatewayRuntimeState {
            endpoint_id: gateway_id.into(),
            connected: true,
            session_authority: true,
            instance_id: Some(instance_id.into()),
            ..Default::default()
        },
    );
    engine.connections.lock().await.insert(
        gateway_id.into(),
        ConnectedGateway {
            http,
            ws,
            ws_task: tokio::spawn(async {}),
            sync_lock: Default::default(),
            display_name: "Gateway".into(),
        },
    );
}

#[tokio::test]
async fn dispatch_set_include_hidden_sessions_toggles_state_and_triggers_discovery() {
    timeout(Duration::from_secs(5), async {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("index.sqlite3");
        let store = LocalIndexStore::open_at(db_path, MasterKey::generate()).unwrap();
        let keystore = Arc::new(MemoryKeyStore::new());
        let engine = Arc::new(HomiesEngine::new(keystore, store, MasterKey::generate()).unwrap());
        assert!(!engine.state.read().await.include_hidden_sessions);

        let (url, seen) = spawn_hidden_sessions_gateway().await;
        attach_test_gateway(&engine, "gw", "inst-1", &url).await;
        assert!(seen.lock().unwrap().is_empty());

        // 1. Initial normal sync must keep `include_hidden == false` without widening or extra polls.
        let ev_init = engine.dispatch(CoreCommand::RefreshAll).await.unwrap();
        assert!(!engine.state.read().await.include_hidden_sessions);
        assert_eq!(*seen.lock().unwrap(), vec![false, false]);
        let CoreEvent::StateUpdated {
            snapshot: init_snap,
        } = ev_init
        else {
            panic!("expected StateUpdated");
        };
        assert!(init_snap
            .conversations
            .iter()
            .any(|c| c.id == "dm:inst-1:vis-1"));
        assert!(!init_snap
            .conversations
            .iter()
            .any(|c| c.id == "dm:inst-1:hid-1"));

        // 2. Opting in widens discovery and projects hidden sessions without marking them locally archived.
        seen.lock().unwrap().clear();
        let ev_on = engine
            .dispatch(CoreCommand::SetIncludeHiddenSessions {
                include_hidden: true,
            })
            .await
            .unwrap();
        assert!(engine.state.read().await.include_hidden_sessions);
        assert_eq!(*seen.lock().unwrap(), vec![true, true]);
        let CoreEvent::StateUpdated { snapshot } = ev_on else {
            panic!("expected StateUpdated");
        };
        let vis_on = snapshot
            .conversations
            .iter()
            .find(|c| c.id == "dm:inst-1:vis-1")
            .expect("vis-1 present when widened");
        let hid_on = snapshot
            .conversations
            .iter()
            .find(|c| c.id == "dm:inst-1:hid-1")
            .expect("hid-1 present when widened");
        assert!(!vis_on.is_archived);
        assert!(!hid_on.is_archived);

        // Attach messages, draft, pending state, alias, selection, and a distinct local-archived chat.
        {
            let mut st = engine.state.write().await;
            let hid = st.direct_chats.get_mut("dm:inst-1:hid-1").unwrap();
            hid.messages.push(build_optimistic_message(
                "dm:inst-1:hid-1",
                "hidden note",
                "sub-hid",
                1,
                200,
                Vec::new(),
            ));
            hid.active_admission_id = Some("adm-hid".into());
            hid.streaming_text = "pending reply".into();
            st.drafts_text
                .insert("dm:inst-1:hid-1".into(), "keep hidden draft".into());
            st.prefs.insert(
                "dm:inst-1:hid-1".into(),
                ConversationPref {
                    conversation_id: "dm:inst-1:hid-1".into(),
                    is_pinned: true,
                    is_archived: false,
                },
            );
            st.direct_aliases
                .insert("dm:gw:hid-1".into(), "dm:inst-1:hid-1".into());
            st.open_conversation_id = Some("dm:inst-1:hid-1".into());

            st.direct_chats.insert(
                "dm:inst-1:local-arch".into(),
                DirectChatRecord::new(
                    "dm:inst-1:local-arch",
                    "gw",
                    "local-arch",
                    "Locally Archived",
                ),
            );
            st.prefs.insert(
                "dm:inst-1:local-arch".into(),
                ConversationPref {
                    conversation_id: "dm:inst-1:local-arch".into(),
                    is_pinned: false,
                    is_archived: true,
                },
            );
        }

        // 3. Opting out narrows discovery and removes hid-1 from the off snapshot while keeping vis-1.
        seen.lock().unwrap().clear();
        let ev_off = engine
            .dispatch(CoreCommand::SetIncludeHiddenSessions {
                include_hidden: false,
            })
            .await
            .unwrap();
        assert!(!engine.state.read().await.include_hidden_sessions);
        assert_eq!(*seen.lock().unwrap(), vec![false, false]);
        let CoreEvent::StateUpdated { snapshot: off_snap } = ev_off else {
            panic!("expected StateUpdated");
        };
        assert!(
            off_snap
                .conversations
                .iter()
                .any(|c| c.id == "dm:inst-1:vis-1"),
            "normal session vis-1 must remain present when hidden sessions are off"
        );
        assert!(
            !off_snap
                .conversations
                .iter()
                .any(|c| c.id == "dm:inst-1:hid-1"),
            "widened-only session hid-1 must be absent when hidden sessions are off"
        );
        let local_arch = off_snap
            .conversations
            .iter()
            .find(|c| c.id == "dm:inst-1:local-arch")
            .expect("locally archived normal chat stays distinct from gateway visibility");
        assert!(local_arch.is_archived);

        // Cached chat state, messages, drafts, pending admission, alias, selection, and prefs survive.
        let st = engine.state.read().await;
        let preserved = st
            .direct_chats
            .get("dm:inst-1:hid-1")
            .expect("hidden chat record must not be deleted");
        assert_eq!(preserved.messages.len(), 1);
        assert_eq!(preserved.messages[0].text, "hidden note");
        assert_eq!(preserved.active_admission_id.as_deref(), Some("adm-hid"));
        assert_eq!(preserved.streaming_text, "pending reply");
        assert_eq!(st.drafts_text["dm:inst-1:hid-1"], "keep hidden draft");
        assert!(st.prefs["dm:inst-1:hid-1"].is_pinned);
        assert!(!st.prefs["dm:inst-1:hid-1"].is_archived);
        assert_eq!(st.resolve_direct_id("dm:gw:hid-1"), "dm:inst-1:hid-1");
        assert_eq!(st.open_conversation_id.as_deref(), Some("dm:inst-1:hid-1"));
    })
    .await
    .expect("loopback hidden-session toggle test timed out");
}

#[tokio::test]
async fn hidden_sessions_hide_on_failed_refresh_ignore_stale_wide_and_reappear_when_normal() {
    #[derive(Clone, Copy)]
    enum Mode {
        NormalOnly,
        FailNormal,
        UnhideHid1,
    }

    let mode = Arc::new(Mutex::new(Mode::NormalOnly));
    let wide_entered = Arc::new(Notify::new());
    let release_wide = Arc::new(Notify::new());
    let hold_slow_wide = Arc::new(AtomicBool::new(false));

    let spawn_controllable = |is_slow_alias: bool| {
        let mode = Arc::clone(&mode);
        let wide_entered = Arc::clone(&wide_entered);
        let release_wide = Arc::clone(&release_wide);
        let hold_slow_wide = Arc::clone(&hold_slow_wide);
        async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let mode = Arc::clone(&mode);
                    let wide_entered = Arc::clone(&wide_entered);
                    let release_wide = Arc::clone(&release_wide);
                    let hold_slow_wide = Arc::clone(&hold_slow_wide);
                    tokio::spawn(async move {
                        let Some(stream) = reject_non_ws_http_if_needed(stream).await else {
                            return;
                        };
                        let Ok(ws) =
                            accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                                if let Some(proto) = req.headers().get("sec-websocket-protocol") {
                                    if let Ok(val) = proto.to_str() {
                                        let first = val.split(',').next().unwrap_or("").trim();
                                        if !first.is_empty() {
                                            if let Ok(hv) = first.parse() {
                                                resp.headers_mut()
                                                    .insert("sec-websocket-protocol", hv);
                                            }
                                        }
                                    }
                                }
                                Ok(resp)
                            })
                            .await
                        else {
                            return;
                        };
                        let (mut tx, mut rx) = ws.split();
                        let ready = json!({
                            "jsonrpc": "2.0",
                            "method": "gateway.ready",
                            "params": {"session_authority": true}
                        });
                        if tx
                            .send(Message::Text(format!("{ready}\n").into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        while let Some(Ok(Message::Text(txt))) = rx.next().await {
                            for frame in parse_ndjson_frames(&txt).unwrap() {
                                if let IncomingFrame::ServerRequest(req) = frame {
                                    let params = req.params.unwrap_or(Value::Null);
                                    let resp = match req.method.as_str() {
                                        "profiles.list" | "subagent.list" | "model.options" => {
                                            RpcResponse::ok(req.id, json!([]))
                                        }
                                        "session.list" => {
                                            let inc =
                                                params["include_hidden"].as_bool().unwrap_or(false);
                                            let stored = params["scope"].as_str() == Some("stored");
                                            if is_slow_alias
                                                && inc
                                                && stored
                                                && hold_slow_wide.load(Ordering::SeqCst)
                                            {
                                                wide_entered.notify_one();
                                                release_wide.notified().await;
                                            }
                                            let cur = *mode.lock().unwrap();
                                            match (stored, inc, cur) {
                                                (true, false, Mode::FailNormal) => {
                                                    RpcResponse::err(
                                                        req.id,
                                                        -32000,
                                                        "normal refresh failed".to_string(),
                                                        None,
                                                    )
                                                }
                                                (false, false, Mode::FailNormal) => {
                                                    RpcResponse::err(
                                                        req.id,
                                                        -32000,
                                                        "live refresh failed".to_string(),
                                                        None,
                                                    )
                                                }
                                                (true, false, Mode::NormalOnly) => RpcResponse::ok(
                                                    req.id,
                                                    json!([dashboard_row(
                                                        "vis-1",
                                                        "Visible",
                                                        "Preview",
                                                        1_700_000_100.0,
                                                        1,
                                                    )]),
                                                ),
                                                (true, false, Mode::UnhideHid1) => RpcResponse::ok(
                                                    req.id,
                                                    json!([
                                                        dashboard_row(
                                                            "vis-1",
                                                            "Visible",
                                                            "Preview",
                                                            1_700_000_100.0,
                                                            1,
                                                        ),
                                                        dashboard_row(
                                                            "hid-1",
                                                            "Now Normal",
                                                            "Restored",
                                                            1_700_000_200.0,
                                                            4,
                                                        ),
                                                    ]),
                                                ),
                                                (true, true, _) => RpcResponse::ok(
                                                    req.id,
                                                    json!([
                                                        dashboard_row(
                                                            "vis-1",
                                                            "Visible",
                                                            "Preview",
                                                            1_700_000_100.0,
                                                            1,
                                                        ),
                                                        dashboard_row(
                                                            "hid-1",
                                                            "Hidden",
                                                            "Secret",
                                                            1_700_000_200.0,
                                                            2,
                                                        ),
                                                        dashboard_row(
                                                            "hid-late",
                                                            "Late Wide",
                                                            "Stale",
                                                            1_700_000_300.0,
                                                            1,
                                                        ),
                                                    ]),
                                                ),
                                                _ => RpcResponse::ok(req.id, json!([])),
                                            }
                                        }
                                        _ => RpcResponse::err(
                                            req.id,
                                            -32601,
                                            "unused".to_string(),
                                            None,
                                        ),
                                    };
                                    let line = resp.to_ndjson_line().unwrap();
                                    let _ = tx.send(Message::Text(line.into())).await;
                                }
                            }
                        }
                    });
                }
            });
            format!("http://{addr}")
        }
    };

    timeout(Duration::from_secs(5), async {
        let dir = tempdir().unwrap();
        let store =
            LocalIndexStore::open_at(dir.path().join("index.sqlite3"), MasterKey::generate())
                .unwrap();
        let engine = Arc::new(
            HomiesEngine::new(
                Arc::new(MemoryKeyStore::new()),
                store,
                MasterKey::generate(),
            )
            .unwrap(),
        );

        let fast_url = spawn_controllable(false).await;
        let slow_url = spawn_controllable(true).await;
        attach_test_gateway(&engine, "gw-fast", "inst-1", &fast_url).await;

        // Normal first sync -> wide opt-in -> failed normal refresh on opt-out.
        engine.sync_one_gateway("gw-fast").await.unwrap();
        engine
            .dispatch(CoreCommand::SetIncludeHiddenSessions {
                include_hidden: true,
            })
            .await
            .unwrap();
        {
            let mut st = engine.state.write().await;
            st.drafts_text
                .insert("dm:inst-1:hid-1".into(), "preserved draft".into());
        }

        *mode.lock().unwrap() = Mode::FailNormal;
        let ev_failed_off = engine
            .dispatch(CoreCommand::SetIncludeHiddenSessions {
                include_hidden: false,
            })
            .await
            .unwrap();
        let CoreEvent::StateUpdated {
            snapshot: failed_off_snap,
        } = ev_failed_off
        else {
            panic!("expected StateUpdated");
        };
        assert!(
            failed_off_snap
                .conversations
                .iter()
                .any(|c| c.id == "dm:inst-1:vis-1"),
            "normal chats must survive a failed normal refresh"
        );
        assert!(
            !failed_off_snap
                .conversations
                .iter()
                .any(|c| c.id == "dm:inst-1:hid-1" || c.id == "dm:inst-1:hid-late"),
            "widened-only discoveries must be absent immediately even when normal refresh fails"
        );

        // Stale wide response arriving after opt-out must not leak widened-only sessions.
        *mode.lock().unwrap() = Mode::NormalOnly;
        attach_test_gateway(&engine, "gw-slow", "inst-1", &slow_url).await;
        engine.set_include_hidden_sessions(true).await;
        hold_slow_wide.store(true, Ordering::SeqCst);
        let eng_slow = Arc::clone(&engine);
        let slow_wide_task = tokio::spawn(async move {
            eng_slow.sync_one_gateway("gw-slow").await.unwrap();
        });
        wide_entered.notified().await;

        // Disable while gw-slow's wide query is still in flight, sync gw-fast normally, then release gw-slow.
        engine.set_include_hidden_sessions(false).await;
        engine.sync_one_gateway("gw-fast").await.unwrap();
        hold_slow_wide.store(false, Ordering::SeqCst);
        release_wide.notify_one();
        slow_wide_task.await.unwrap();

        let after_stale = engine.snapshot().await;
        assert!(after_stale
            .conversations
            .iter()
            .any(|c| c.id == "dm:inst-1:vis-1"));
        assert!(
            !after_stale
                .conversations
                .iter()
                .any(|c| c.id == "dm:inst-1:hid-1" || c.id == "dm:inst-1:hid-late"),
            "late wide response must not leak widened-only sessions into normal snapshot"
        );

        // When hid-1 is later seen in a normal sync, it reappears with its preserved draft intact.
        *mode.lock().unwrap() = Mode::UnhideHid1;
        engine.sync_one_gateway("gw-fast").await.unwrap();
        let reappeared = engine.snapshot().await;
        let hid_restored = reappeared
            .conversations
            .iter()
            .find(|c| c.id == "dm:inst-1:hid-1")
            .expect("session seen normally must reappear");
        assert_eq!(hid_restored.title, "Now Normal");
        assert_eq!(hid_restored.draft_text.as_deref(), Some("preserved draft"));
        assert!(!reappeared
            .conversations
            .iter()
            .any(|c| c.id == "dm:inst-1:hid-late"));
    })
    .await
    .expect("stale wide / failed normal refresh test timed out");
}
