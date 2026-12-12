//! Strict local WebSocket tests for Homies v0.2.2 cross-surface discovery, misleading readiness
//! adaptation, hosted-group pagination, global `latest_seq` room-log cursors, and bounded
//! partial/repeated transcript history paging.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayCredentials, GatewayHttpClient, HermesError,
    IncomingFrame, RpcResponse, WsAuth, GATEWAY_SUBPROTOCOL,
};
use homies_security::{MasterKey, MemoryKeyStore};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use crate::dto::CoreCommand;
use crate::engine::{ConnectedGateway, HomiesEngine};
use crate::error::CoreError;
use crate::state::{DirectChatRecord, GatewayRuntimeState};
use crate::store::{ConversationPref, LocalIndexStore};
use crate::store_intents::OutboundIntentStatus;

type RpcCalls = Arc<Mutex<Vec<(String, Value)>>>;

async fn spawn_strict_ws_gateway<F>(ready_authority: bool, mut handler: F) -> (String, RpcCalls)
where
    F: FnMut(&str, &Value) -> std::result::Result<Value, (i64, String, Option<Value>)>
        + Send
        + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: RpcCalls = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                let proto = req
                    .headers()
                    .get("sec-websocket-protocol")
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or("");
                assert!(
                    proto
                        .split(',')
                        .map(str::trim)
                        .any(|p| p == GATEWAY_SUBPROTOCOL),
                    "expected {GATEWAY_SUBPROTOCOL} subprotocol"
                );
                resp.headers_mut().insert(
                    "sec-websocket-protocol",
                    GATEWAY_SUBPROTOCOL.parse().unwrap(),
                );
                Ok(resp)
            })
            .await
            .unwrap();

            let ready = json!({
                "jsonrpc": "2.0",
                "method": "gateway.ready",
                "params": {"session_authority": ready_authority}
            });
            if ws
                .send(Message::Text(format!("{ready}\n").into()))
                .await
                .is_err()
            {
                continue;
            }

            while let Some(Ok(Message::Text(txt))) = ws.next().await {
                for frame in parse_ndjson_frames(&txt).unwrap() {
                    if let IncomingFrame::ServerRequest(req) = frame {
                        let params = req.params.clone().unwrap_or(Value::Null);
                        recorded
                            .lock()
                            .unwrap()
                            .push((req.method.clone(), params.clone()));
                        let resp = match handler(&req.method, &params) {
                            Ok(val) => RpcResponse::ok(req.id, val),
                            Err((code, msg, data)) => RpcResponse::err(req.id, code, msg, data),
                        };
                        let line = resp.to_ndjson_line().unwrap();
                        if ws.send(Message::Text(line.into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });

    (format!("http://{addr}"), log)
}

fn new_test_engine() -> (tempfile::TempDir, Arc<HomiesEngine>) {
    let dir = tempdir().unwrap();
    let store =
        LocalIndexStore::open_at(dir.path().join("index.sqlite3"), MasterKey::generate()).unwrap();
    let engine = Arc::new(
        HomiesEngine::new(
            Arc::new(MemoryKeyStore::new()),
            store,
            MasterKey::generate(),
        )
        .unwrap(),
    );
    (dir, engine)
}

async fn attach_ws_with_closed_http(
    engine: &Arc<HomiesEngine>,
    gw_id: &str,
    ws_base_url: &str,
    ready_authority: bool,
) {
    let ep_ws = AgentEndpoint::new(gw_id, "GW", ws_base_url);
    let http_ws = GatewayHttpClient::new(ep_ws, GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http_ws, &WsAuth::Ticket("tkt-local".into()))
        .await
        .unwrap();
    let ep_closed = AgentEndpoint::new(gw_id, "GW", "http://127.0.0.1:9");
    let http_closed =
        GatewayHttpClient::new(ep_closed.clone(), GatewayCredentials::default()).unwrap();
    engine.fleet.lock().unwrap().upsert(ep_closed).unwrap();
    engine.state.write().await.gateways.insert(
        gw_id.to_string(),
        GatewayRuntimeState {
            endpoint_id: gw_id.to_string(),
            connected: true,
            session_authority: ready_authority,
            ..Default::default()
        },
    );
    engine.connections.lock().await.insert(
        gw_id.to_string(),
        ConnectedGateway {
            http: http_closed,
            ws,
            ws_task: tokio::spawn(async {}),
            sync_lock: Default::default(),
            display_name: "GW".to_string(),
        },
    );
}

#[tokio::test]
async fn engine_standalone_misleading_ready_create_submit_stop_and_no_permission_retry() {
    let (_dir, engine) = new_test_engine();
    let fail_submit_perm = Arc::new(Mutex::new(false));
    let perm_flag = Arc::clone(&fail_submit_perm);

    let (url, log) = spawn_strict_ws_gateway(true, move |method, params| match method {
        "session.create" => {
            if params.get("request_id").is_some() {
                return Err((
                    4000,
                    "invalid params for session.create: request_id: Extra inputs are not permitted — the client and server differ".into(),
                    None,
                ));
            }
            assert_eq!(params["source"], "gui");
            assert_eq!(params["idempotency_key"], "intent-create-1");
            assert_eq!(params["title"], "Ops Thread");
            assert_eq!(params["profile"], "work");
            assert_eq!(params["model"], "gpt-5");
            assert_eq!(params["reasoning_effort"], "high");
            Ok(json!({"session_id": "rt-42", "session_key": "dur-42"}))
        }
        "profiles.list" => Ok(json!([{"name": "work", "active": true}])),
        "session.list" => {
            assert!(params.get("scope").is_none());
            assert!(params.get("offset").is_none());
            Ok(json!([{"session_id": "dur-42", "title": ""}]))
        }
        "session.active_list" => {
            assert!(params.get("limit").is_none());
            Ok(json!([{"id": "rt-42", "session_key": "dur-42", "status": "idle"}]))
        }
        "session.resume" => Ok(json!({"id": "rt-42", "messages": []})),
        "prompt.submit" => {
            assert!(params.get("surface").is_none());
            assert!(params.get("submission_id").is_none());
            assert_eq!(params["profile"], "work");
            if *perm_flag.lock().unwrap() {
                return Err((4003, "permission_denied: not subscribed".into(), None));
            }
            Ok(json!({"status": "streaming", "user_row_id": 1}))
        }
        "session.interrupt" => {
            assert!(params.get("execution_generation").is_none());
            assert_eq!(params["session_id"], "rt-42");
            assert_eq!(params["profile"], "work");
            Ok(json!({"ok": true}))
        }
        "subagent.list" | "model.options" => Ok(json!([])),
        _ => Err((-32601, "unknown method".into(), None)),
    })
    .await;

    attach_ws_with_closed_http(&engine, "gw", &url, true).await;

    engine
        .dispatch(CoreCommand::CreateDirectChat {
            gateway_id: "gw".into(),
            profile: Some("work".into()),
            title: Some("Ops Thread".into()),
            model: Some("gpt-5".into()),
            reasoning_effort: Some("high".into()),
            intent_id: Some("intent-create-1".into()),
        })
        .await
        .unwrap();

    let conv_id = "dm:gw:dur-42";
    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats[conv_id];
        assert_eq!(chat.title, "Ops Thread");
        assert_eq!(chat.profile.as_deref(), Some("work"));
        assert_eq!(chat.model.as_deref(), Some("gpt-5"));
        assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-42"));
        assert_eq!(st.resolve_direct_id("dm:gw:rt-42"), conv_id);
        assert!(!st.gateways["gw"].session_authority);
    }

    engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: conv_id.into(),
            text: "check status".into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: Vec::new(),
            intent_id: Some("send-1".into()),
        })
        .await
        .unwrap();

    engine
        .dispatch(CoreCommand::StopConversation {
            conversation_id: conv_id.into(),
        })
        .await
        .unwrap();

    // Flip `prompt.submit` to return `permission_denied`: caller must NOT auto-retry.
    *fail_submit_perm.lock().unwrap() = true;
    let submits_before = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "prompt.submit")
        .count();
    let perm_res = engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: conv_id.into(),
            text: "denied turn".into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: Vec::new(),
            intent_id: Some("send-denied".into()),
        })
        .await;
    assert!(perm_res.is_err());
    let submits_after = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "prompt.submit")
        .count();
    assert_eq!(
        submits_after - submits_before,
        1,
        "permission_denied must propagate without caller-side prompt retry"
    );
}

#[tokio::test]
async fn standalone_cross_surface_discovery_exceeds_old_limits_and_retains_partial_failures() {
    let (_dir, engine) = new_test_engine();
    engine.set_include_hidden_sessions(true).await;

    let phase = Arc::new(Mutex::new(1usize));
    let phase_ref = Arc::clone(&phase);

    let (url, log) = spawn_strict_ws_gateway(false, move |method, params| {
        let current_phase = *phase_ref.lock().unwrap();
        match method {
            "profiles.list" => {
                if current_phase == 2 {
                    return Err((-32000, "transient profiles failure".into(), None));
                }
                Ok(json!([
                    {"name": "default", "active": true},
                    {"name": "work", "active": false}
                ]))
            }
            "session.list" => {
                assert!(params.get("scope").is_none());
                assert!(params.get("offset").is_none());
                assert_eq!(params["include_hidden"], true);
                assert!(params["limit"].as_u64().unwrap() > 200);
                match params.get("profile").and_then(Value::as_str) {
                    Some("default") => {
                        let rows: Vec<Value> = (0..240)
                            .map(|i| {
                                json!({
                                    "session_id": format!("dur-def-{i}"),
                                    "title": format!("Default {i}"),
                                    "message_count": 2
                                })
                            })
                            .collect();
                        Ok(json!({"sessions": rows}))
                    }
                    Some("work") => {
                        if current_phase == 2 {
                            return Err((
                                -32000,
                                "work profile temporarily unavailable".into(),
                                None,
                            ));
                        }
                        Ok(json!({"sessions": [
                            {"session_id": "dur-work-1", "title": "Work 1", "message_count": 5}
                        ]}))
                    }
                    other => panic!("unexpected profile {other:?}"),
                }
            }
            "session.active_list" => {
                assert!(params.get("limit").is_none());
                assert!(params.get("offset").is_none());
                match params.get("profile").and_then(Value::as_str) {
                    Some("default") => {
                        let statuses = [
                            "working",
                            "streaming",
                            "waiting",
                            "starting",
                            "resuming",
                            "idle",
                        ];
                        let rows: Vec<Value> = (0..115)
                            .map(|i| {
                                json!({
                                    "id": format!("rt-live-{i}"),
                                    "session_key": format!("dur-live-{i}"),
                                    "status": statuses[i % statuses.len()],
                                    "title": format!("Live {i}")
                                })
                            })
                            .collect();
                        Ok(json!({"sessions": rows}))
                    }
                    Some("work") => Ok(json!({"sessions": []})),
                    other => panic!("unexpected active_list profile {other:?}"),
                }
            }
            "subagent.list" | "model.options" => Ok(json!([])),
            _ => Err((-32601, "unknown".into(), None)),
        }
    })
    .await;

    attach_ws_with_closed_http(&engine, "gw", &url, false).await;
    {
        let mut st = engine.state.write().await;
        st.direct_chats.insert(
            "dm:gw:rt-live-0".into(),
            DirectChatRecord::new("dm:gw:rt-live-0", "gw", "rt-live-0", ""),
        );
        st.prefs.insert(
            "dm:gw:rt-live-0".into(),
            ConversationPref {
                conversation_id: "dm:gw:rt-live-0".into(),
                is_pinned: true,
                is_archived: false,
            },
        );
    }

    engine.sync_one_gateway("gw").await.unwrap();
    {
        let st = engine.state.read().await;
        // 240 stored default + 115 live default + 1 stored work = 356 distinct 1:1 chats.
        assert_eq!(st.direct_chats.len(), 356);
        let promoted = &st.direct_chats["dm:gw:dur-live-0"];
        assert_eq!(promoted.runtime_session_id.as_deref(), Some("rt-live-0"));
        assert!(promoted.running, "status=working must mark running");
        assert!(!st.direct_chats["dm:gw:dur-live-5"].running, "status=idle");
        assert!(st.prefs["dm:gw:dur-live-0"].is_pinned);
        assert_eq!(st.resolve_direct_id("dm:gw:rt-live-0"), "dm:gw:dur-live-0");
        assert_eq!(st.gateways["gw"].profiles.len(), 2);
    }

    // Phase 2: `profiles.list` and `work` stored list fail; prior profiles, sessions, and prefs stay intact.
    *phase.lock().unwrap() = 2;
    engine.sync_one_gateway("gw").await.unwrap();
    {
        let st = engine.state.read().await;
        assert!(st.include_hidden_sessions);
        assert_eq!(st.gateways["gw"].profiles.len(), 2);
        assert!(st.direct_chats.contains_key("dm:gw:dur-work-1"));
        assert!(st.gateways["gw"]
            .sessions
            .iter()
            .any(|s| s.session_id == "dur-work-1"));
        assert_eq!(st.direct_chats.len(), 356);
    }
    assert!(log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m.starts_with("session."))
        .all(|(_, p)| p.get("offset").is_none()));
}

#[tokio::test]
async fn hosted_groups_paging_beyond_200_and_room_log_cursor_safe_under_global_latest_seq() {
    let (_dir, engine) = new_test_engine();
    let fail_groups_page2 = Arc::new(Mutex::new(false));
    let fail_g2 = Arc::clone(&fail_groups_page2);
    let extra_event_ready = Arc::new(Mutex::new(false));
    let extra_ev = Arc::clone(&extra_event_ready);

    let (url, _log) = spawn_strict_ws_gateway(true, move |method, params| match method {
        "profiles.list" | "subagent.list" | "model.options" => Ok(json!([])),
        "session.list" => Ok(json!([])),
        "groups.capabilities" => Ok(json!({
            "protocol_version": 1,
            "driver": true,
            "authority_gateway_id": "auth-gw",
            "seatable_profiles": ["default"]
        })),
        "groups.list" => {
            let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0);
            if offset == 0 {
                let rooms: Vec<Value> = (0..200)
                    .map(|i| {
                        json!({
                            "room_id": format!("r-{i}"),
                            "name": format!("Room {i}"),
                            "authority_gateway_id": "auth-gw"
                        })
                    })
                    .collect();
                Ok(json!({"rooms": rooms, "next_offset": 200}))
            } else if offset == 200 {
                if *fail_g2.lock().unwrap() {
                    return Err((-32000, "page 2 failed".into(), None));
                }
                let rooms: Vec<Value> = (200..245)
                    .map(|i| {
                        json!({
                            "room_id": format!("r-{i}"),
                            "name": format!("Room {i}"),
                            "authority_gateway_id": "auth-gw"
                        })
                    })
                    .collect();
                Ok(json!({"rooms": rooms, "next_offset": null}))
            } else {
                panic!("unexpected groups.list offset {offset}");
            }
        }
        "groups.state" => {
            let rid = params["room_id"].as_str().unwrap_or("r-0");
            Ok(json!({"room": {"room_id": rid, "name": rid, "authority_gateway_id": "auth-gw"}}))
        }
        "groups.log" => {
            let rid = params["room_id"].as_str().unwrap();
            let since = params["since_seq"].as_i64().unwrap();
            if rid == "r-1" && since >= 200 {
                return Err((-32000, "log page 2 transient error".into(), None));
            }
            if since == 0 {
                let events: Vec<Value> = (1..=200)
                    .map(|seq| {
                        json!({
                            "room_id": rid,
                            "seq": seq,
                            "event_id": format!("ev-{seq}"),
                            "kind": "message.user",
                            "payload": {"text": format!("msg {seq}")}
                        })
                    })
                    .collect();
                Ok(json!({
                    "events": events,
                    "cursor": 200,
                    "latest_seq": 9_000,
                    "has_more": true
                }))
            } else if since == 200 {
                let events: Vec<Value> = (201..=230)
                    .map(|seq| {
                        json!({
                            "room_id": rid,
                            "seq": seq,
                            "event_id": format!("ev-{seq}"),
                            "kind": "message.user",
                            "payload": {"text": format!("msg {seq}")}
                        })
                    })
                    .collect();
                Ok(json!({
                    "events": events,
                    "cursor": 230,
                    "latest_seq": 9_000,
                    "has_more": false
                }))
            } else if since == 230 && *extra_ev.lock().unwrap() {
                // Event at seq=300 (< global latest_seq 9000) must not have been skipped!
                Ok(json!({
                    "events": [{
                        "room_id": rid,
                        "seq": 300,
                        "event_id": "ev-300",
                        "kind": "message.user",
                        "payload": {"text": "msg 300"}
                    }],
                    "cursor": 300,
                    "latest_seq": 9_005,
                    "has_more": false
                }))
            } else {
                Ok(json!({
                    "events": [],
                    "cursor": since,
                    "latest_seq": 9_000,
                    "has_more": false
                }))
            }
        }
        _ => Err((-32601, "unknown".into(), None)),
    })
    .await;

    attach_ws_with_closed_http(&engine, "gw", &url, true).await;
    engine.sync_one_gateway("gw").await.unwrap();
    assert_eq!(engine.state.read().await.rooms.len(), 245);

    // Partial failure on page 2 of `groups.list` preserves all 245 rooms.
    *fail_groups_page2.lock().unwrap() = true;
    engine.sync_one_gateway("gw").await.unwrap();
    assert_eq!(engine.state.read().await.rooms.len(), 245);

    // Open `room:r-0`: pages 1..=200 and 201..=230 load; cursor stops at 230 (not 9000).
    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "room:r-0".into(),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        assert_eq!(st.room_messages["room:r-0"].len(), 230);
        assert_eq!(st.room_cursors["room:r-0"], 230);
    }

    // Event at seq=300 (< global 9000) arrives and is picked up from cursor 230.
    *extra_event_ready.lock().unwrap() = true;
    engine.sync_open_group_if_needed().await.unwrap();
    {
        let st = engine.state.read().await;
        assert_eq!(st.room_messages["room:r-0"].len(), 231);
        assert_eq!(st.room_cursors["room:r-0"], 300);
    }

    // Partial failure on page 2 of `room:r-1` retains page 1's 200 messages and cursor 200.
    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "room:r-1".into(),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        assert_eq!(st.room_messages["room:r-1"].len(), 200);
        assert_eq!(st.room_cursors["room:r-1"], 200);
    }
}

#[tokio::test]
async fn direct_transcript_paging_preserves_cursor_across_refresh_and_handles_partial_or_repeated_pages(
) {
    let (_dir, engine) = new_test_engine();
    let fail_cur2 = Arc::new(Mutex::new(true));
    let fail_flag = Arc::clone(&fail_cur2);

    let (url, log) = spawn_strict_ws_gateway(true, move |method, params| match method {
        "session.resume" => Ok(json!({"session_id": "rt-h1", "messages": []})),
        "session.transcript" => {
            assert!(params.get("offset").is_none());
            match params.get("cursor").and_then(Value::as_str) {
                None => Ok(json!({
                    "items": [
                        {"row_id": 101, "role": "user", "text": "newest user"},
                        {"row_id": 102, "role": "assistant", "text": "newest reply"}
                    ],
                    "next_cursor": "c-1",
                    "has_more": true
                })),
                Some("c-1") => Ok(json!({
                    "items": [
                        {"row_id": 51, "role": "user", "text": "older user"},
                        {"row_id": 52, "role": "assistant", "text": "older reply"}
                    ],
                    "next_cursor": "c-2",
                    "has_more": true
                })),
                Some("c-2") => {
                    if *fail_flag.lock().unwrap() {
                        return Err((-32000, "transient transcript read failure".into(), None));
                    }
                    // Repeated cursor/rows from buggy peer must terminate `has_more` safely.
                    Ok(json!({
                        "items": [
                            {"row_id": 51, "role": "user", "text": "older user"},
                            {"row_id": 52, "role": "assistant", "text": "older reply"}
                        ],
                        "next_cursor": "c-2",
                        "has_more": true
                    }))
                }
                other => panic!("unexpected transcript cursor {other:?}"),
            }
        }
        _ => Err((-32601, "unused".into(), None)),
    })
    .await;

    attach_ws_with_closed_http(&engine, "gw", &url, true).await;
    let conv_id = "dm:gw:s-hist";
    engine.state.write().await.direct_chats.insert(
        conv_id.into(),
        DirectChatRecord::new(conv_id, "gw", "s-hist", "History Chat"),
    );

    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: conv_id.into(),
        })
        .await
        .unwrap();
    engine
        .dispatch(CoreCommand::LoadMoreMessages {
            conversation_id: conv_id.into(),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats[conv_id];
        assert_eq!(chat.messages.len(), 4);
        assert_eq!(chat.transcript_cursor.as_deref(), Some("c-2"));
        assert!(chat.has_more);
    }

    // Periodic tail refresh (`offset = 0`, `cursor = None`) must not clobber `c-2`.
    engine.refresh_open_direct_if_needed().await.unwrap();
    assert_eq!(
        engine.state.read().await.direct_chats[conv_id]
            .transcript_cursor
            .as_deref(),
        Some("c-2")
    );

    // Transient page-3 failure preserves all 4 previously loaded messages and cursor `c-2`.
    engine
        .dispatch(CoreCommand::LoadMoreMessages {
            conversation_id: conv_id.into(),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats[conv_id];
        assert_eq!(chat.messages.len(), 4);
        assert_eq!(chat.transcript_cursor.as_deref(), Some("c-2"));
        assert!(chat.has_more);
    }

    // Repeated response on `c-2` stops paging (`has_more = false`) without duplicating rows.
    *fail_cur2.lock().unwrap() = false;
    engine
        .dispatch(CoreCommand::LoadMoreMessages {
            conversation_id: conv_id.into(),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats[conv_id];
        assert_eq!(chat.messages.len(), 4);
        assert!(!chat.has_more);
    }
    assert!(log
        .lock()
        .unwrap()
        .iter()
        .all(|(_, p)| p.get("offset").is_none()));
}

type HttpCalls = Arc<Mutex<Vec<(String, String, String, Value)>>>;

async fn spawn_mock_http_server<F>(mut handler: F) -> (String, HttpCalls)
where
    F: FnMut(&str, &str, &str, &HashMap<String, String>, &Value) -> (u16, Value) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls: HttpCalls = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                match stream.read(&mut tmp).await {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break Some(pos + 4);
                        }
                    }
                }
            };
            let Some(hend) = header_end else {
                continue;
            };
            let head_str = String::from_utf8_lossy(&buf[..hend]).to_string();
            let mut lines = head_str.split("\r\n");
            let req_line = lines.next().unwrap_or("");
            let mut parts = req_line.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let target = parts.next().unwrap_or("").to_string();
            let mut headers = HashMap::new();
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                }
            }
            let content_len = headers
                .get("content-length")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            while buf.len() < hend + content_len {
                match stream.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            let body_slice = &buf[hend..buf.len().min(hend + content_len)];
            let body_json: Value = serde_json::from_slice(body_slice).unwrap_or(Value::Null);
            let (path, query) = target
                .split_once('?')
                .map_or((target.as_str(), ""), |(p, q)| (p, q));
            recorded.lock().unwrap().push((
                method.clone(),
                path.to_string(),
                query.to_string(),
                body_json.clone(),
            ));
            let (status, resp_val) = handler(&method, path, query, &headers, &body_json);
            let reason = match status {
                200 => "OK",
                401 => "Unauthorized",
                403 => "Forbidden",
                404 => "Not Found",
                503 => "Service Unavailable",
                _ => "Error",
            };
            let payload = serde_json::to_vec(&resp_val).unwrap();
            let resp_head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(resp_head.as_bytes()).await;
            let _ = stream.write_all(&payload).await;
            let _ = stream.shutdown().await;
        }
    });

    (format!("http://{addr}"), calls)
}

async fn attach_ws_and_http(
    engine: &Arc<HomiesEngine>,
    gw_id: &str,
    ws_base_url: &str,
    http_base_url: &str,
    ready_authority: bool,
) {
    let ep_ws = AgentEndpoint::new(gw_id, "GW", ws_base_url);
    let http_ws = GatewayHttpClient::new(ep_ws, GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http_ws, &WsAuth::Ticket("tkt-local".into()))
        .await
        .unwrap();
    let ep_http = AgentEndpoint::new(gw_id, "GW", http_base_url);
    let http = GatewayHttpClient::new(ep_http.clone(), GatewayCredentials::default()).unwrap();
    engine.fleet.lock().unwrap().upsert(ep_http).unwrap();
    engine.state.write().await.gateways.insert(
        gw_id.to_string(),
        GatewayRuntimeState {
            endpoint_id: gw_id.to_string(),
            connected: true,
            session_authority: ready_authority,
            ..Default::default()
        },
    );
    engine.connections.lock().await.insert(
        gw_id.to_string(),
        ConnectedGateway {
            http,
            ws,
            ws_task: tokio::spawn(async {}),
            sync_lock: Default::default(),
            display_name: "GW".to_string(),
        },
    );
}

#[tokio::test]
async fn standalone_ambiguous_create_and_send_block_public_replay_rebinding_and_misleading_reconnect_retry(
) {
    let (_dir, engine) = new_test_engine();

    let (url_sa, log_sa) = spawn_strict_ws_gateway(false, |method, _| match method {
        "session.create" => Ok(json!({"ok": true})),
        "session.resume" => Ok(json!({"id": "rt-amb", "messages": []})),
        "prompt.submit" => Ok(json!({"ok": true})),
        _ => Err((-32601, "unknown".into(), None)),
    })
    .await;
    attach_ws_with_closed_http(&engine, "gw", &url_sa, false).await;

    // 1. `CreateDirectChat` receives malformed 200 missing `session_id`: must not replay on 2nd call or RetrySubmission.
    let create_cmd = CoreCommand::CreateDirectChat {
        gateway_id: "gw".into(),
        profile: Some("work".into()),
        title: Some("Original Title".into()),
        model: Some("gpt-5".into()),
        reasoning_effort: None,
        intent_id: Some("ambig-create-1".into()),
    };
    assert!(engine.dispatch(create_cmd.clone()).await.is_err());
    assert!(engine.dispatch(create_cmd).await.is_err());
    // Rebinding the same intent_id to a different title is rejected without mutating state.
    assert!(engine
        .dispatch(CoreCommand::CreateDirectChat {
            gateway_id: "gw".into(),
            profile: Some("work".into()),
            title: Some("Rebound Title".into()),
            model: Some("gpt-5".into()),
            reasoning_effort: None,
            intent_id: Some("ambig-create-1".into()),
        })
        .await
        .is_err());

    let create_calls = log_sa
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "session.create")
        .count();
    assert_eq!(create_calls, 1, "ambiguous create must never replay");

    // 2. `SendMessage` receives ambiguous unacknowledged response: 2nd public call & rebind are blocked.
    let conv_id = "dm:gw:s-amb";
    let mut seeded = DirectChatRecord::new(conv_id, "gw", "s-amb", "Ambig Chat");
    seeded.runtime_session_id = Some("rt-amb".into());
    seeded.profile = Some("work".into());
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert(conv_id.into(), seeded);

    let send_cmd = CoreCommand::SendMessage {
        conversation_id: conv_id.into(),
        text: "charge card once".into(),
        thread_id: None,
        model: None,
        reasoning_effort: None,
        attachments: Vec::new(),
        intent_id: Some("ambig-send-1".into()),
    };
    assert!(engine.dispatch(send_cmd.clone()).await.is_err());
    assert!(engine.dispatch(send_cmd).await.is_err());
    assert!(engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: conv_id.into(),
            text: "different text".into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: Vec::new(),
            intent_id: Some("ambig-send-1".into()),
        })
        .await
        .is_err());

    let submit_calls = log_sa
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "prompt.submit")
        .count();
    assert_eq!(submit_calls, 1, "ambiguous send must never replay");

    // 3. Reconnect with a fresh misleading `session_authority: true` flag and attempt `RetrySubmission`.
    let (url_mis, log_mis) = spawn_strict_ws_gateway(true, |method, _| match method {
        "prompt.receipt" => Err((-32601, "unknown method: prompt.receipt".into(), None)),
        other => panic!("unexpected replay RPC after reconnect: {other}"),
    })
    .await;
    attach_ws_with_closed_http(&engine, "gw", &url_mis, true).await;

    assert!(engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: "pending:create:gw".into(),
            intent_id: "ambig-create-1".into(),
        })
        .await
        .is_err());
    assert!(engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: conv_id.into(),
            intent_id: "ambig-send-1".into(),
        })
        .await
        .is_err());

    let mis_calls = log_mis.lock().unwrap().clone();
    assert!(
        !mis_calls
            .iter()
            .any(|(m, _)| m == "session.create" || m == "prompt.submit"),
        "misleading-ready reconnect must not replay uncertain mutations"
    );
    let st = engine.state.read().await;
    assert_eq!(
        st.open_intents["ambig-create-1"].payload.status,
        OutboundIntentStatus::Submitting
    );
    assert_eq!(
        st.open_intents["ambig-create-1"].payload.failure_retryable,
        Some(false)
    );
    assert_eq!(
        st.open_intents["ambig-create-1"].payload.text,
        "Original Title"
    );
    assert_eq!(
        st.open_intents["ambig-send-1"].payload.status,
        OutboundIntentStatus::Submitting
    );
    assert_eq!(
        st.open_intents["ambig-send-1"].payload.failure_retryable,
        Some(false)
    );
    assert_eq!(
        st.open_intents["ambig-send-1"].payload.text,
        "charge card once"
    );
    drop(st);

    // 4. Positive control: a known pre-send no-connection failure CAN still be retried safely.
    engine.connections.lock().await.remove("gw");
    let offline_cmd = CoreCommand::CreateDirectChat {
        gateway_id: "gw".into(),
        profile: Some("work".into()),
        title: Some("Offline First".into()),
        model: None,
        reasoning_effort: None,
        intent_id: Some("offline-ok-1".into()),
    };
    assert!(engine.dispatch(offline_cmd.clone()).await.is_err());
    let (url_ok, log_ok) = spawn_strict_ws_gateway(false, |method, params| match method {
        "session.create" => {
            assert_eq!(params["idempotency_key"], "offline-ok-1");
            Ok(json!({"session_id": "rt-ok-1", "session_key": "dur-ok-1"}))
        }
        "profiles.list"
        | "session.list"
        | "session.active_list"
        | "subagent.list"
        | "model.options" => Ok(json!([])),
        _ => Err((-32601, "unused".into(), None)),
    })
    .await;
    attach_ws_with_closed_http(&engine, "gw", &url_ok, false).await;
    engine.dispatch(offline_cmd).await.unwrap();
    assert_eq!(
        log_ok
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "session.create")
            .count(),
        1
    );

    // 5. Negative case: generic `-32000` on an unkeyed standalone `prompt.submit` (and `session.create`)
    // may have completed server-side and must refuse both repeat public dispatch and `RetrySubmission`.
    let (url_err, log_err) = spawn_strict_ws_gateway(false, |method, _| match method {
        "session.create" => Err((-32000, "internal error after create".into(), None)),
        "session.resume" => Ok(json!({"id": "rt-32k", "messages": []})),
        "prompt.submit" => Err((-32000, "internal error after submit".into(), None)),
        _ => Err((-32601, "unused".into(), None)),
    })
    .await;
    attach_ws_with_closed_http(&engine, "gw", &url_err, false).await;

    let mut s32k = DirectChatRecord::new("dm:gw:s-32k", "gw", "s-32k", "32k");
    s32k.runtime_session_id = Some("rt-32k".into());
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert("dm:gw:s-32k".into(), s32k);

    let sa_send_32k = CoreCommand::SendMessage {
        conversation_id: "dm:gw:s-32k".into(),
        text: "unkeyed standalone -32000".into(),
        thread_id: None,
        model: None,
        reasoning_effort: None,
        attachments: Vec::new(),
        intent_id: Some("sa-32k-send".into()),
    };
    assert!(engine.dispatch(sa_send_32k.clone()).await.is_err());
    assert!(engine.dispatch(sa_send_32k).await.is_err());
    assert!(engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: "dm:gw:s-32k".into(),
            intent_id: "sa-32k-send".into(),
        })
        .await
        .is_err());
    assert_eq!(
        log_err
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "prompt.submit")
            .count(),
        1,
        "generic -32000 on unkeyed standalone submit must never replay"
    );
}

#[tokio::test]
async fn named_profile_history_and_previews_forward_profile_batch_200_advance_known_cursor_and_preserve_http_errors(
) {
    let (_dir, engine) = new_test_engine();

    let (ws_url, ws_log) = spawn_strict_ws_gateway(false, |method, params| match method {
        "profiles.list" => Ok(json!([
            {"name": "default", "active": true},
            {"name": "work", "active": false}
        ])),
        "session.list" => match params.get("profile").and_then(Value::as_str) {
            Some("default") => Ok(json!({
                "sessions": [
                    {"session_id": "def-only", "title": "Def Only"},
                    {"session_id": "shared-id", "title": "Def"}
                ]
            })),
            Some("work") => {
                let mut rows: Vec<Value> = (0..209)
                    .map(|i| json!({"session_id": format!("w-{i}"), "title": format!("W {i}")}))
                    .collect();
                rows.push(json!({"session_id": "shared-id", "title": "Work Shared"}));
                Ok(json!({"sessions": rows}))
            }
            other => panic!("unexpected profile {other:?}"),
        },
        "session.active_list" | "subagent.list" | "model.options" => Ok(json!([])),
        "session.resume" => match params["session_id"].as_str() {
            Some("s-cursor") => Ok(json!({
                "session_id": "rt-cur",
                "message_count": 3,
                "messages": [
                    {"row_id": 20, "role": "user", "text": "known-20"},
                    {"row_id": 21, "role": "assistant", "text": "known-21"}
                ]
            })),
            Some("s-empty") => Ok(json!({"session_id": "rt-emp", "messages": []})),
            _ => Ok(json!({"session_id": "rt-x", "messages": []})),
        },
        "session.transcript" => match (
            params["session_id"].as_str(),
            params.get("cursor").and_then(Value::as_str),
        ) {
            (Some("s-cursor"), None) => Ok(json!({
                "items": [{"row_id": 21, "role": "assistant", "text": "known-21"}],
                "next_cursor": "c-known",
                "has_more": true
            })),
            // Page of already-known items with a FRESH advancing cursor `c-older` must NOT stop paging!
            (Some("s-cursor"), Some("c-known")) => Ok(json!({
                "items": [{"row_id": 20, "role": "user", "text": "known-20"}],
                "next_cursor": "c-older",
                "has_more": true
            })),
            (Some("s-cursor"), Some("c-older")) => Ok(json!({
                "items": [{"row_id": 10, "role": "user", "text": "oldest-10"}],
                "next_cursor": null,
                "has_more": false
            })),
            (Some("s-empty"), None) => {
                Ok(json!({"items": [], "next_cursor": null, "has_more": false}))
            }
            other => panic!("unexpected transcript call {other:?}"),
        },
        _ => Err((-32601, "unused".into(), None)),
    })
    .await;

    let (http_url, http_log) = spawn_mock_http_server(|method, path, query, _, body| match (method, path) {
        ("GET", "/api/plugins/conduit_push/capabilities") => (200, json!({"ok": true})),
        ("POST", "/api/plugins/conduit_push/sessions/latest-preview") => {
            let ids = body["ids"].as_array().unwrap();
            assert!(ids.len() <= 200, "latest-preview batch exceeded 200: {}", ids.len());
            if query == "profile=default" {
                (
                    200,
                    json!({
                        "ok": true,
                        "sessions": {
                            "def-only": {"role": "assistant", "text": "default-only-preview", "at": 1700000010.0},
                            "shared-id": {"role": "assistant", "text": "DEFAULT SECRET PREVIEW", "at": 1700000011.0}
                        }
                    }),
                )
            } else if query == "profile=work" {
                let mut map = serde_json::Map::new();
                for id in ids.iter().filter_map(Value::as_str) {
                    if id == "w-0" || id == "w-205" {
                        map.insert(
                            id.to_string(),
                            json!({"role": "assistant", "text": format!("{id}-preview"), "at": 1700000020.0}),
                        );
                    }
                }
                (200, json!({"ok": true, "sessions": Value::Object(map)}))
            } else {
                panic!("missing profile query on latest-preview: '{query}'");
            }
        }
        ("POST", "/api/plugins/conduit_push/sessions/history-page") => {
            let sid = body["session_id"].as_str().unwrap_or("");
            if sid == "w-0" {
                assert_eq!(query, "profile=work");
                (200, json!({"ok": true, "messages": [{"row_id": 1, "role": "user", "text": "from work profile"}], "has_more": false}))
            } else if sid == "s-fallback" {
                assert_eq!(query, "profile=work");
                (404, json!({"detail": "plugin route absent"}))
            } else if sid == "s-503" {
                (503, json!({"detail": "backend overloaded"}))
            } else {
                (404, json!({"detail": "use ws"}))
            }
        }
        ("GET", "/api/sessions/s-fallback/messages") => {
            assert!(query.contains("profile=work"), "fallback GET messages must carry profile=work, got '{query}'");
            (200, json!({"messages": [{"row_id": 2, "role": "assistant", "text": "from fallback messages"}], "has_more": false}))
        }
        ("GET", "/api/sessions/s-503/messages") => (503, json!({"detail": "backend overloaded"})),
        _ => (404, json!({"ok": false})),
    })
    .await;

    attach_ws_and_http(&engine, "gw", &ws_url, &http_url, false).await;
    engine.sync_one_gateway("gw").await.unwrap();

    // Verify `latest-preview` uses real `sessions` map across both <=200 and >200 batches without cross-profile leakage.
    {
        let hcalls = http_log.lock().unwrap().clone();
        let work_previews: Vec<usize> = hcalls
            .iter()
            .filter(|(_, p, q, _)| {
                p == "/api/plugins/conduit_push/sessions/latest-preview" && q == "profile=work"
            })
            .map(|(_, _, _, b)| b["ids"].as_array().unwrap().len())
            .collect();
        assert_eq!(work_previews, vec![200, 9]);
        let st = engine.state.read().await;
        assert_eq!(
            st.direct_chats["dm:gw:def-only"].last_preview.as_deref(),
            Some("default-only-preview")
        );
        assert_eq!(
            st.direct_chats["dm:gw:w-0"].last_preview.as_deref(),
            Some("w-0-preview")
        );
        assert_eq!(
            st.direct_chats["dm:gw:w-205"].last_preview.as_deref(),
            Some("w-205-preview"),
            "preview from second >200 batch must be attached to work session"
        );
        assert_ne!(
            st.direct_chats["dm:gw:shared-id"].last_preview.as_deref(),
            Some("DEFAULT SECRET PREVIEW"),
            "must never attach another profile's preview"
        );
    }

    // Verify `POST .../sessions/history-page?profile=work` and fallback `GET /api/sessions/{id}/messages?...&profile=work`.
    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "dm:gw:w-0".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        engine.state.read().await.direct_chats["dm:gw:w-0"].messages[0].text,
        "from work profile"
    );

    let mut fb = DirectChatRecord::new("dm:gw:s-fallback", "gw", "s-fallback", "FB");
    fb.profile = Some("work".into());
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert("dm:gw:s-fallback".into(), fb);
    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "dm:gw:s-fallback".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        engine.state.read().await.direct_chats["dm:gw:s-fallback"].messages[0].text,
        "from fallback messages"
    );

    // Verify already-known intermediate WS transcript page with advancing cursor `c-older` continues to `oldest-10`.
    engine.state.write().await.direct_chats.insert(
        "dm:gw:s-cursor".into(),
        DirectChatRecord::new("dm:gw:s-cursor", "gw", "s-cursor", "Cursor Chat"),
    );
    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "dm:gw:s-cursor".into(),
        })
        .await
        .unwrap();
    engine
        .dispatch(CoreCommand::LoadMoreMessages {
            conversation_id: "dm:gw:s-cursor".into(),
        })
        .await
        .unwrap();
    assert!(
        engine.state.read().await.direct_chats["dm:gw:s-cursor"].has_more,
        "advancing cursor on known items must keep has_more=true"
    );
    engine
        .dispatch(CoreCommand::LoadMoreMessages {
            conversation_id: "dm:gw:s-cursor".into(),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats["dm:gw:s-cursor"];
        assert_eq!(chat.messages.len(), 3);
        assert_eq!(chat.messages[0].text, "oldest-10");
        assert!(!chat.has_more);
    }

    // Verify terminal empty response at unchanged offset=0 avoids retry loops on `LoadMoreMessages`.
    engine.state.write().await.direct_chats.insert(
        "dm:gw:s-empty".into(),
        DirectChatRecord::new("dm:gw:s-empty", "gw", "s-empty", "Empty"),
    );
    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "dm:gw:s-empty".into(),
        })
        .await
        .unwrap();
    let tx_before = ws_log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p)| m == "session.transcript" && p["session_id"] == "s-empty")
        .count();
    engine
        .dispatch(CoreCommand::LoadMoreMessages {
            conversation_id: "dm:gw:s-empty".into(),
        })
        .await
        .unwrap();
    let tx_after = ws_log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p)| m == "session.transcript" && p["session_id"] == "s-empty")
        .count();
    assert_eq!(tx_before, 1);
    assert_eq!(tx_after, 1, "terminal empty response must not loop");

    // Verify actual HTTP 503 error is preserved when WS is unavailable.
    engine
        .connections
        .lock()
        .await
        .get("gw")
        .unwrap()
        .ws
        .close()
        .await
        .unwrap();
    engine.state.write().await.direct_chats.insert(
        "dm:gw:s-503".into(),
        DirectChatRecord::new("dm:gw:s-503", "gw", "s-503", "Err 503"),
    );
    let err = engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "dm:gw:s-503".into(),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CoreError::Hermes(HermesError::HttpStatus { status: 503, .. })
        ),
        "expected HTTP 503 preserved, got {err:?}"
    );
}

#[tokio::test]
async fn canonical_dashboard_discovers_stored_sessions_beyond_200_via_http_and_respects_auth_and_storage(
) {
    let (_dir, engine) = new_test_engine();
    let http_mode = Arc::new(Mutex::new("ok"));
    let mode_ref = Arc::clone(&http_mode);

    let (ws_url, _ws_log) = spawn_strict_ws_gateway(true, |method, params| match method {
        "profiles.list" => Ok(json!([
            {"name": "default", "active": true},
            {"name": "work", "active": false}
        ])),
        "session.list" => {
            assert_eq!(params["limit"], 200);
            match (params["scope"].as_str(), params["profile"].as_str()) {
                (Some("stored"), Some("default")) => Ok(json!({
                    "sessions": [{"session_id": "def-1", "title": "Default 1"}]
                })),
                (Some("stored"), Some("work")) => {
                    let rows: Vec<Value> = (0..200)
                        .map(|i| json!({"session_id": format!("dur-work-{i}"), "title": format!("W {i}")}))
                        .collect();
                    Ok(json!({"sessions": rows}))
                }
                (Some("live"), _) => Ok(json!({"sessions": []})),
                other => panic!("unexpected canonical session.list {other:?}"),
            }
        }
        "subagent.list" | "model.options" => Ok(json!([])),
        _ => Err((-32601, "unused".into(), None)),
    })
    .await;

    let (http_url, http_log) = spawn_mock_http_server(move |method, path, query, _, _| {
        if method == "GET" && path == "/api/sessions" {
            let mode = *mode_ref.lock().unwrap();
            assert!(
                query.contains("profile=work"),
                "unsaturated default profile must not hit /api/sessions, got '{query}'"
            );
            assert!(query.contains("limit=100") && query.contains("order=recent"));
            assert!(
                query.contains("exclude_sources=kanban%2Ctool%2Coneshot%2Capi_server%2Csubagent")
                    || query.contains("exclude_sources=kanban,tool,oneshot,api_server,subagent"),
                "must exclude internal sources on /api/sessions, got '{query}'"
            );
            if mode == "forbidden" {
                return (403, json!({"detail": "forbidden"}));
            }
            if mode == "corrupt_work" {
                return (
                    200,
                    json!({
                        "sessions": [],
                        "total": 0,
                        "limit": 100,
                        "offset": 0,
                        "storage": {"work": "corrupt"}
                    }),
                );
            }
            let offset: usize = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("offset="))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            if mode == "truncated_midway" && offset >= 100 {
                return (
                    200,
                    json!({
                        "sessions": [],
                        "total": 230,
                        "limit": 100,
                        "offset": offset,
                        "storage": {}
                    }),
                );
            }
            let end = (offset + 100).min(230);
            let mut rows: Vec<Value> = (offset..end)
                .map(|i| {
                    json!({
                        "id": format!("dur-work-{i}"),
                        "title": format!("W {i}"),
                        "source": "gui",
                        "started_at": 1000.0 + i as f64,
                        "message_count": 2
                    })
                })
                .collect();
            if offset == 200 {
                rows.push(json!({"id": "internal-sub", "title": "Sub", "source": "subagent"}));
                rows.push(json!({"id": "internal-kan", "title": "Kan", "source": "kanban"}));
                rows.push(json!({"id": "hidden-row", "title": "Hid", "source": "gui", "hidden": true}));
                rows.push(json!({"id": "wrong-prof", "title": "Other", "source": "gui", "profile": "default"}));
            }
            return (
                200,
                json!({
                    "sessions": rows,
                    "total": 230,
                    "limit": 100,
                    "offset": offset,
                    "storage": {}
                }),
            );
        }
        (404, json!({"ok": false}))
    })
    .await;

    attach_ws_and_http(&engine, "gw", &ws_url, &http_url, true).await;
    engine.sync_one_gateway("gw").await.unwrap();

    {
        let st = engine.state.read().await;
        assert!(
            st.direct_chats.contains_key("dm:gw:dur-work-225"),
            "stored session >200 must be discovered via GET /api/sessions"
        );
        assert_eq!(
            st.direct_chats["dm:gw:dur-work-225"].profile.as_deref(),
            Some("work")
        );
        assert!(!st.direct_chats.contains_key("dm:gw:internal-sub"));
        assert!(!st.direct_chats.contains_key("dm:gw:internal-kan"));
        assert!(!st.direct_chats.contains_key("dm:gw:hidden-row"));
        assert!(!st.direct_chats.contains_key("dm:gw:wrong-prof"));
        assert_eq!(st.direct_chats.len(), 231);
    }

    // Profile-scoped `storage: {"work": "corrupt"}` treats discovery as partial and retains cached >200 rows.
    *http_mode.lock().unwrap() = "corrupt_work";
    engine.sync_one_gateway("gw").await.unwrap();
    assert!(engine.state.read().await.gateways["gw"]
        .sessions
        .iter()
        .any(|s| s.effective_id() == "dur-work-225"));

    // Empty page when `total` still indicates more rows also treats discovery as partial and retains >200 rows.
    *http_mode.lock().unwrap() = "truncated_midway";
    engine.sync_one_gateway("gw").await.unwrap();
    assert!(engine.state.read().await.gateways["gw"]
        .sessions
        .iter()
        .any(|s| s.effective_id() == "dur-work-225"));

    // 403 auth rejection stops after 1 request without widening access (never retries without `profile`).
    http_log.lock().unwrap().clear();
    *http_mode.lock().unwrap() = "forbidden";
    engine.sync_one_gateway("gw").await.unwrap();
    let api_calls: Vec<String> = http_log
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, p, _, _)| p == "/api/sessions")
        .map(|(_, _, q, _)| q.clone())
        .collect();
    assert_eq!(api_calls.len(), 1, "must not retry or widen on 403");
    assert!(api_calls[0].contains("profile=work"));
}

#[tokio::test]
async fn non_default_profile_hosted_groups_route_profile_preserve_partial_and_reject_collisions() {
    let (_dir, engine) = new_test_engine();
    let phase = Arc::new(Mutex::new(1usize));
    let phase_ref = Arc::clone(&phase);

    let (ws_url, ws_log) = spawn_strict_ws_gateway(true, move |method, params| {
        let p = *phase_ref.lock().unwrap();
        match method {
            "profiles.list" => Ok(json!([
                {"name": "default", "active": true},
                {"name": "work", "active": false}
            ])),
            "session.list" | "subagent.list" | "model.options" => Ok(json!([])),
            "groups.capabilities" => Ok(json!({
                "protocol_version": 1,
                "driver": true,
                "authority_gateway_id": "auth-gw",
                "seatable_profiles": ["default", "work"]
            })),
            "groups.list" => {
                if p == 3 {
                    // Malformed success missing `rooms` must fail and preserve last known rooms.
                    return Ok(json!({"ok": true}));
                }
                match params.get("profile").and_then(Value::as_str) {
                    Some("default") => Ok(json!({
                        "rooms": [
                            {"room_id": "r-def", "name": "Default Room", "authority_gateway_id": "auth-gw"},
                            {"room_id": "r-collide", "name": "Collide Def", "authority_gateway_id": "auth-gw"}
                        ],
                        "next_offset": null
                    })),
                    Some("work") => {
                        if p == 2 {
                            return Err((-32000, "work DB temporarily locked".into(), None));
                        }
                        Ok(json!({
                            "rooms": [
                                {"room_id": "r-work", "name": "Work Room", "authority_gateway_id": "auth-gw"},
                                {"room_id": "r-collide", "name": "Collide Work", "authority_gateway_id": "auth-gw"}
                            ],
                            "next_offset": null
                        }))
                    }
                    other => panic!("groups.list must pass profile, got {other:?}"),
                }
            }
            "groups.state" => {
                let rid = params["room_id"].as_str().unwrap();
                let prof = params.get("profile").and_then(Value::as_str);
                match rid {
                    "r-work" => assert_eq!(prof, Some("work"), "r-work state must use work profile"),
                    "r-def" => assert_eq!(prof, Some("default"), "r-def state must use default profile"),
                    other => panic!("must not query groups.state for colliding room {other}"),
                }
                Ok(json!({"room": {"room_id": rid, "name": rid, "authority_gateway_id": "auth-gw"}}))
            }
            "groups.log" => {
                assert_eq!(params["room_id"], "r-work");
                assert_eq!(params.get("profile").and_then(Value::as_str), Some("work"));
                Ok(json!({
                    "events": [{
                        "room_id": "r-work",
                        "seq": 1,
                        "event_id": "ev-w-1",
                        "kind": "message.user",
                        "payload": {"text": "work log message"}
                    }],
                    "cursor": 1,
                    "latest_seq": 50,
                    "has_more": false
                }))
            }
            "groups.send" => {
                assert_eq!(params["room_id"], "r-work");
                assert_eq!(params.get("profile").and_then(Value::as_str), Some("work"));
                Ok(json!({
                    "event": {
                        "room_id": "r-work",
                        "seq": 2,
                        "event_id": params["event_id"],
                        "kind": "message.user",
                        "payload": params["payload"]
                    },
                    "accepted": true
                }))
            }
            "groups.stop" => {
                assert_eq!(params["room_id"], "r-work");
                assert_eq!(params.get("profile").and_then(Value::as_str), Some("work"));
                Ok(json!({"ok": true}))
            }
            "groups.rename" => {
                assert_eq!(params["room_id"], "r-work");
                assert_eq!(params.get("profile").and_then(Value::as_str), Some("work"));
                Ok(json!({"room": {"room_id": "r-work", "name": params["name"], "authority_gateway_id": "auth-gw"}}))
            }
            _ => Err((-32601, "unused".into(), None)),
        }
    })
    .await;

    attach_ws_with_closed_http(&engine, "gw", &ws_url, true).await;
    engine.sync_one_gateway("gw").await.unwrap();

    // Non-default profile room `r-work` routes state, log, send, stop, and rename with `profile: "work"`.
    engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "room:r-work".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        engine.state.read().await.room_messages["room:r-work"][0].text,
        "work log message"
    );

    engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: "room:r-work".into(),
            text: "ship it".into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: Vec::new(),
            intent_id: Some("grp-work-1".into()),
        })
        .await
        .unwrap();
    engine
        .dispatch(CoreCommand::StopConversation {
            conversation_id: "room:r-work".into(),
        })
        .await
        .unwrap();
    engine
        .dispatch(CoreCommand::RenameGroup {
            room_id: "r-work".into(),
            name: "Work Renamed".into(),
        })
        .await
        .unwrap();

    // Colliding room `r-collide` rejects operations instead of implicitly routing to `default`.
    assert!(engine
        .dispatch(CoreCommand::OpenConversation {
            conversation_id: "room:r-collide".into(),
        })
        .await
        .is_err());
    assert!(engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: "room:r-collide".into(),
            text: "unsafe".into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: Vec::new(),
            intent_id: Some("grp-collide-1".into()),
        })
        .await
        .is_err());

    // Phase 2 (work profile fails) and Phase 3 (malformed `groups.list` missing `rooms`) retain `r-work` + its `work` owner!
    *phase.lock().unwrap() = 2;
    engine.sync_one_gateway("gw").await.unwrap();
    assert!(engine
        .state
        .read()
        .await
        .rooms
        .iter()
        .any(|r| r.room_id == "r-work"));

    *phase.lock().unwrap() = 3;
    engine.sync_one_gateway("gw").await.unwrap();
    assert!(engine
        .state
        .read()
        .await
        .rooms
        .iter()
        .any(|r| r.room_id == "r-work"));

    // Subsequent stop on retained `r-work` still uses preserved `profile: "work"`.
    engine
        .dispatch(CoreCommand::StopConversation {
            conversation_id: "room:r-work".into(),
        })
        .await
        .unwrap();
    assert!(ws_log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p)| m.starts_with("groups.") && p.get("room_id") == Some(&json!("r-work")))
        .all(|(_, p)| p.get("profile") == Some(&json!("work"))));
}
