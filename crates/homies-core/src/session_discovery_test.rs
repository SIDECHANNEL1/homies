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

async fn spawn_discovery_gateway<F>(mut handler: F) -> (String, RpcLog)
where
    F: FnMut(&str, &Value) -> std::result::Result<Value, (i64, String)> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: RpcLog = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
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
            .unwrap();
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
                            Err((code, msg)) => RpcResponse::err(req.id, code, msg, None),
                        };
                        let _ = ws
                            .send(Message::Text(resp.to_ndjson_line().unwrap().into()))
                            .await;
                    }
                }
            }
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
