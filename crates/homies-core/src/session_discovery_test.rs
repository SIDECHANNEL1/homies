//! Offline tests for cross-surface session discovery, profile binding, and staged promotion.

use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayCredentials, GatewayHttpClient, IncomingFrame,
    ProfileInfo, RpcResponse, SessionListRow, WsAuth,
};
use homies_security::{MasterKey, MemoryKeyStore};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::engine::{ConnectedGateway, HomiesEngine};
use crate::state::{DirectChatRecord, GatewayRuntimeState};
use crate::store::LocalIndexStore;

type RpcLog = Arc<Mutex<Vec<(String, Value)>>>;

async fn spawn_discovery_gateway<F>(handler: F) -> (String, RpcLog)
where
    F: FnMut(&str, &Value) -> std::result::Result<Value, (i64, String)> + Send + 'static,
{
    spawn_discovery_gateway_with_authority(true, handler).await
}

async fn spawn_discovery_gateway_with_authority<F>(
    session_authority: bool,
    handler: F,
) -> (String, RpcLog)
where
    F: FnMut(&str, &Value) -> std::result::Result<Value, (i64, String)> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: RpcLog = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);
    let handler = Arc::new(Mutex::new(handler));

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let recorded = Arc::clone(&recorded);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let Ok(mut ws) = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                    if let Some(proto) = req.headers().get("sec-websocket-protocol") {
                        if let Ok(val) = proto.to_str() {
                            if let Some(first) = val
                                .split(',')
                                .next()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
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
                    "params": {"session_authority": session_authority}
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
                            let params = req.params.clone().unwrap_or(Value::Null);
                            recorded
                                .lock()
                                .unwrap()
                                .push((req.method.clone(), params.clone()));
                            let outcome = (handler.lock().unwrap())(&req.method, &params);
                            let resp = match outcome {
                                Ok(val) => RpcResponse::ok(req.id, val),
                                Err((code, msg)) => RpcResponse::err(req.id, code, msg, None),
                            };
                            let _ = ws
                                .send(Message::Text(resp.to_ndjson_line().unwrap().into()))
                                .await;
                        }
                    }
                }
            });
        }
    });

    (format!("http://{addr}"), log)
}

#[test]
fn merge_discovered_sessions_unions_stored_and_live_by_durable_id() {
    let stored_default = vec![SessionListRow {
        session_id: "dur-1".into(),
        title: String::new(),
        root_title: Some("From TUI".into()),
        message_count: 12,
        ..Default::default()
    }];
    let live_default = vec![SessionListRow {
        session_id: "rt-1".into(),
        resolved_id: Some("dur-1".into()),
        running: true,
        model: Some("claude-sonnet".into()),
        ..Default::default()
    }];
    let stored_work = vec![SessionListRow {
        session_id: "dur-work".into(),
        title: String::new(),
        ..Default::default()
    }];

    let merged = merge_discovered_sessions(vec![
        (Some("default".into()), stored_default, live_default),
        (Some("work".into()), stored_work, Vec::new()),
    ]);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].row.session_id, "dur-1");
    assert!(merged[0].row.running);
    assert_eq!(merged[0].row.model.as_deref(), Some("claude-sonnet"));
    assert_eq!(merged[0].profile.as_deref(), Some("default"));
    assert_eq!(resolve_session_title(&merged[0].row), "From TUI");
    assert_eq!(merged[1].profile.as_deref(), Some("work"));
    assert_eq!(resolve_session_title(&merged[1].row), "");
}

#[test]
fn merge_discovered_sessions_drops_runtime_id_on_profile_conflict() {
    let row = |runtime: &str| SessionListRow {
        session_id: runtime.into(),
        resolved_id: Some("dur-1".into()),
        ..Default::default()
    };
    let merged = merge_discovered_sessions(vec![
        (Some("default".into()), vec![row("rt-default")], Vec::new()),
        (Some("work".into()), vec![row("rt-work")], Vec::new()),
    ]);
    assert_eq!(merged.len(), 1);
    // The session is profile-ambiguous, and neither profile's runtime id may be
    // installed on a chat whose owning profile is unknown.
    assert_eq!(merged[0].profile, None);
    assert_eq!(merged[0].runtime_session_id, None);
}

#[tokio::test]
async fn sync_discovers_stored_and_live_sessions_across_profiles_without_fake_title() {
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
    engine.set_include_hidden_sessions(true).await;

    let (url, log) = spawn_discovery_gateway(|method, params| match method {
        "profiles.list" => Ok(json!([
            ProfileInfo {
                name: "default".into(),
                display_name: Some("Default".into()),
                active: true,
                model: None,
                has_avatar: false,
                description: String::new(),
                bot_title: None,
                ui_meta: None,
                ui_meta_revisions: None,
                extra: Default::default(),
            },
            ProfileInfo {
                name: "work".into(),
                display_name: Some("Work".into()),
                active: false,
                model: None,
                has_avatar: false,
                description: String::new(),
                bot_title: None,
                ui_meta: None,
                ui_meta_revisions: None,
                extra: Default::default(),
            }
        ])),
        "session.list" => {
            assert_eq!(params["include_hidden"], true);
            match (params["scope"].as_str(), params["profile"].as_str()) {
                (Some("stored"), Some("default")) => Ok(json!([
                    {"session_id": "tui-1", "title": "", "message_count": 4}
                ])),
                (Some("live"), Some("default")) => Ok(json!([])),
                (Some("stored"), Some("work")) => Ok(json!([
                    {"session_id": "work-1", "title": "Work thread", "message_count": 2}
                ])),
                (Some("live"), Some("work")) => Ok(json!([
                    {"session_id": "rt-work-1", "resolved_id": "work-1", "running": true}
                ])),
                other => panic!("unexpected session.list params: {other:?}"),
            }
        }
        "subagent.list" | "model.options" => Ok(json!([])),
        _ => Err((-32601, "unused".into())),
    })
    .await;

    let ep = AgentEndpoint::new("gw", "Gateway", &url);
    let http = GatewayHttpClient::new(ep.clone(), GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http, &WsAuth::Token(String::new()))
        .await
        .unwrap();
    engine.fleet.lock().unwrap().upsert(ep).unwrap();
    {
        let mut st = engine.state.write().await;
        st.gateways.insert(
            "gw".into(),
            GatewayRuntimeState {
                endpoint_id: "gw".into(),
                connected: true,
                session_authority: true,
                instance_id: Some("inst-1".into()),
                ..Default::default()
            },
        );
        // Staged local chat keyed by ephemeral runtime id must promote to `work-1`.
        st.direct_chats.insert(
            "dm:inst-1:rt-work-1".into(),
            DirectChatRecord::new("dm:inst-1:rt-work-1", "gw", "rt-work-1", ""),
        );
    }
    engine.connections.lock().await.insert(
        "gw".into(),
        ConnectedGateway {
            http,
            ws,
            ws_task: tokio::spawn(async {}),
            sync_lock: Default::default(),
            display_name: "Gateway".into(),
        },
    );

    engine.sync_one_gateway("gw").await.unwrap();

    let st = engine.state.read().await;
    let tui_chat = &st.direct_chats["dm:inst-1:tui-1"];
    assert_eq!(tui_chat.profile.as_deref(), Some("default"));
    assert_eq!(
        tui_chat.title, "",
        "never synthesize a fake '<gw> Chat' title"
    );

    let work_chat = &st.direct_chats["dm:inst-1:work-1"];
    assert_eq!(work_chat.profile.as_deref(), Some("work"));
    assert_eq!(work_chat.title, "Work thread");
    assert!(work_chat.running);
    assert_eq!(
        st.resolve_direct_id("dm:inst-1:rt-work-1"),
        "dm:inst-1:work-1"
    );

    let list_calls = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "session.list")
        .count();
    assert_eq!(list_calls, 4);
}

#[test]
fn durable_session_id_and_merge_reject_missing_identity_and_fold_lineage() {
    let missing_both = SessionListRow {
        session_id: "   ".into(),
        id: String::new(),
        title: "Orphan".into(),
        resolved_id: Some("ghost-target".into()),
        ..Default::default()
    };
    assert_eq!(durable_session_id(&missing_both), "");

    let ancestor = SessionListRow {
        id: "seg-1".into(),
        title: "Old segment".into(),
        message_count: 10,
        ..Default::default()
    };
    let tip = SessionListRow {
        id: "seg-2".into(),
        title: String::new(),
        last_active: Some(1700000800.0),
        message_count: 14,
        lineage_ids: vec!["seg-1".into(), "seg-2".into()],
        ..Default::default()
    };
    let sibling = SessionListRow {
        session_id: "sib-1".into(),
        title: "Valid sibling".into(),
        ..Default::default()
    };

    let merged = merge_discovered_sessions(vec![(
        Some("default".into()),
        vec![missing_both, ancestor, tip],
        vec![sibling],
    )]);
    assert_eq!(merged.len(), 2);
    assert_eq!(durable_session_id(&merged[0].row), "seg-2");
    assert_eq!(merged[0].row.title, "Old segment");
    assert_eq!(merged[0].row.last_active, Some(1700000800.0));
    assert_eq!(durable_session_id(&merged[1].row), "sib-1");
}

#[tokio::test]
async fn sync_discovers_mixed_null_optionals_and_stored_row_shapes_with_valid_siblings() {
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

    let (url, _) = spawn_discovery_gateway(|method, params| match method {
        "profiles.list" => Ok(json!({"profiles": [{"name": "default", "active": true}]})),
        "session.list" => match params["scope"].as_str() {
            Some("stored") => Ok(json!({
                "sessions": [
                    {
                        "id": "stored-null-1",
                        "title": null,
                        "preview": null,
                        "source": null,
                        "model": null,
                        "started_at": null,
                        "last_active": 1700000900.0,
                        "message_count": null,
                        "is_active": true,
                        "pinned": true,
                        "archived": null,
                        "_lineage_root_id": "anc-0",
                        "_lineage_ids": ["anc-0", "stored-null-1"]
                    },
                    {
                        "session_id": "stored-sibling-2",
                        "id": "stored-sibling-2",
                        "title": "Valid Sibling Thread",
                        "preview": "Sibling preview",
                        "started_at": 1700000500.0,
                        "message_count": 5,
                        "running": false,
                        "model": "gpt-5"
                    }
                ],
                "scope": "stored"
            })),
            Some("live") => Ok(json!([
                {
                    "session_id": "rt-sib-2",
                    "resolved_id": "stored-sibling-2",
                    "title": null,
                    "running": true
                }
            ])),
            other => panic!("unexpected scope: {other:?}"),
        },
        "subagent.list" | "model.options" => Ok(json!([])),
        _ => Err((-32601, "unused".into())),
    })
    .await;

    let ep = AgentEndpoint::new("gw", "Gateway", &url);
    let http = GatewayHttpClient::new(ep.clone(), GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http, &WsAuth::Token(String::new()))
        .await
        .unwrap();
    engine.fleet.lock().unwrap().upsert(ep).unwrap();
    {
        let mut st = engine.state.write().await;
        st.gateways.insert(
            "gw".into(),
            GatewayRuntimeState {
                endpoint_id: "gw".into(),
                connected: true,
                session_authority: true,
                instance_id: Some("inst-1".into()),
                ..Default::default()
            },
        );
        st.direct_chats.insert(
            "dm:inst-1:anc-0".into(),
            DirectChatRecord::new("dm:inst-1:anc-0", "gw", "anc-0", ""),
        );
        st.drafts_text
            .insert("dm:inst-1:anc-0".into(), "unsent draft".into());
        st.open_conversation_id = Some("dm:inst-1:anc-0".into());
    }
    engine.connections.lock().await.insert(
        "gw".into(),
        ConnectedGateway {
            http,
            ws,
            ws_task: tokio::spawn(async {}),
            sync_lock: Default::default(),
            display_name: "Gateway".into(),
        },
    );

    engine.sync_one_gateway("gw").await.unwrap();

    let st = engine.state.read().await;
    assert!(!st.direct_chats.contains_key("dm:inst-1:anc-0"));
    let untitled = &st.direct_chats["dm:inst-1:stored-null-1"];
    assert_eq!(untitled.title, "");
    assert_eq!(untitled.updated_at, 1700000900);
    assert!(!untitled.running);
    assert!(st.prefs["dm:inst-1:stored-null-1"].is_pinned);
    assert_eq!(st.drafts_text["dm:inst-1:stored-null-1"], "unsent draft");
    assert_eq!(
        st.open_conversation_id.as_deref(),
        Some("dm:inst-1:stored-null-1")
    );

    let sibling = &st.direct_chats["dm:inst-1:stored-sibling-2"];
    assert_eq!(sibling.title, "Valid Sibling Thread");
    assert!(sibling.running);
    assert_eq!(sibling.model.as_deref(), Some("gpt-5"));
}

#[tokio::test]
async fn non_authority_and_scope_rejecting_gateways_discover_unscoped_null_title_rows() {
    let (na_url, na_log) = spawn_discovery_gateway_with_authority(false, |method, params| {
        match method {
            "session.list" => {
                assert!(
                    params.get("scope").is_none(),
                    "non-authority session.list must omit scope"
                );
                Ok(json!({
                    "sessions": [
                        {"id": "na-null", "title": null, "preview": null, "started_at": null},
                        {"id": "na-valid", "title": "Standalone Sibling", "started_at": 1700000100.0}
                    ]
                }))
            }
            "session.active_list" => Ok(json!([])),
            other => panic!("unexpected method {other}"),
        }
    })
    .await;
    let ep = AgentEndpoint::new("na", "Standalone", &na_url);
    let http = GatewayHttpClient::new(ep, GatewayCredentials::default()).unwrap();
    let client = homies_hermes::GatewayClient::new().unwrap();
    let ws = client
        .connect_with_http(&http, &WsAuth::Token(String::new()))
        .await
        .unwrap();
    let discovered = discover_gateway_sessions(&ws, &[], false).await;
    assert_eq!(discovered.len(), 2);
    assert_eq!(durable_session_id(&discovered[0].row), "na-null");
    assert_eq!(discovered[0].row.title, "");
    assert_eq!(durable_session_id(&discovered[1].row), "na-valid");
    assert_eq!(discovered[1].row.title, "Standalone Sibling");
    let calls = na_log.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "session.list");
    assert_eq!(calls[1].0, "session.active_list");
}

#[test]
fn hidden_session_visibility_respects_backend_and_profile_boundaries() {
    use homies_hermes::FleetRegistry;

    use crate::state::AppState;

    let mut st = AppState::new(false);
    st.gateways.insert(
        "gw-a".into(),
        GatewayRuntimeState {
            endpoint_id: "gw-a".into(),
            connected: true,
            session_authority: true,
            instance_id: Some("inst-a".into()),
            ..Default::default()
        },
    );
    st.gateways.insert(
        "gw-b".into(),
        GatewayRuntimeState {
            endpoint_id: "gw-b".into(),
            connected: true,
            session_authority: true,
            instance_id: Some("inst-b".into()),
            ..Default::default()
        },
    );
    let mut fleet = FleetRegistry::new();
    let ep_a = AgentEndpoint::new("gw-a", "Gateway A", "http://127.0.0.1:9101");
    let ep_b = AgentEndpoint::new("gw-b", "Gateway B", "http://127.0.0.1:9102");
    fleet.upsert(ep_a).unwrap();
    fleet.upsert(ep_b).unwrap();

    let row = |id: &str, title: &str| SessionListRow {
        id: id.into(),
        title: title.into(),
        ..Default::default()
    };
    let has_conv = |state: &AppState, id: &str| {
        state
            .snapshot(&fleet)
            .conversations
            .iter()
            .any(|c| c.id == id)
    };

    // 1. Normal discovery across profiles on inst-a and on distinct backend inst-b.
    let normal_a = merge_discovered_sessions(vec![
        (
            Some("default".into()),
            vec![row("vis-def", "Default Visible")],
            Vec::new(),
        ),
        (
            Some("work".into()),
            vec![row("vis-work", "Work Visible")],
            Vec::new(),
        ),
    ]);
    st.apply_gateway_discovery("gw-a", normal_a, None, false);

    let normal_b = merge_discovered_sessions(vec![(
        Some("default".into()),
        vec![row("shared-sid", "Backend B Normal")],
        Vec::new(),
    )]);
    st.apply_gateway_discovery("gw-b", normal_b, None, false);

    // 2. Opt-in widened discovery on inst-a discovers hidden sessions per profile, including shared-sid on work.
    st.set_hidden_sessions_enabled(true);
    let wide_a = merge_discovered_sessions(vec![
        (
            Some("default".into()),
            vec![
                row("vis-def", "Default Visible"),
                row("hid-def", "Default Hidden"),
            ],
            Vec::new(),
        ),
        (
            Some("work".into()),
            vec![
                row("vis-work", "Work Visible"),
                row("hid-work", "Work Hidden"),
                row("shared-sid", "Work Hidden Shared"),
            ],
            Vec::new(),
        ),
    ]);
    st.apply_gateway_discovery("gw-a", wide_a, None, true);
    assert!(has_conv(&st, "dm:inst-a:hid-def"));
    assert!(has_conv(&st, "dm:inst-a:hid-work"));
    assert!(has_conv(&st, "dm:inst-a:shared-sid"));
    assert!(has_conv(&st, "dm:inst-b:shared-sid"));

    // 3. Disabling hidden sessions removes inst-a's widened-only rows while keeping inst-b's normal shared-sid.
    st.set_hidden_sessions_enabled(false);
    // A normal row under a conflicting profile ("default" vs "work") must not unhide work's hidden session.
    let cross_profile_normal = merge_discovered_sessions(vec![(
        Some("default".into()),
        vec![
            row("vis-def", "Default Visible"),
            row("shared-sid", "Wrong Profile"),
        ],
        Vec::new(),
    )]);
    st.apply_gateway_discovery("gw-a", cross_profile_normal, None, false);

    assert!(has_conv(&st, "dm:inst-a:vis-def"));
    assert!(has_conv(&st, "dm:inst-a:vis-work"));
    assert!(has_conv(&st, "dm:inst-b:shared-sid"));
    assert!(!has_conv(&st, "dm:inst-a:hid-def"));
    assert!(!has_conv(&st, "dm:inst-a:hid-work"));
    assert!(!has_conv(&st, "dm:inst-a:shared-sid"));

    // 4. Seeing hid-work normally under its own profile ("work") restores only hid-work.
    let unhide_work = merge_discovered_sessions(vec![(
        Some("work".into()),
        vec![
            row("vis-work", "Work Visible"),
            row("hid-work", "Work Restored"),
        ],
        Vec::new(),
    )]);
    st.apply_gateway_discovery("gw-a", unhide_work, None, false);
    assert!(has_conv(&st, "dm:inst-a:hid-work"));
    assert!(!has_conv(&st, "dm:inst-a:hid-def"));
    assert!(!has_conv(&st, "dm:inst-a:shared-sid"));
}
