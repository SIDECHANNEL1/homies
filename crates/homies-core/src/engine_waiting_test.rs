//! Offline tests for WS-first direct waits (`srq-<n>`), cancellation, and HTTP fallback.

use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayCredentials, GatewayHttpClient, IncomingFrame,
    RpcResponse, ServerPromptKind, ServerPromptRequest, WsAuth,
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
use crate::state::{DirectChatRecord, GatewayRuntimeState};
use crate::store::LocalIndexStore;

#[derive(Debug, Clone)]
enum RecordedFrame {
    Rpc(String, Value),
    ServerResponse(String, Value),
}

type FrameLog = Arc<Mutex<Vec<RecordedFrame>>>;

#[derive(Clone, Copy)]
enum ApprovalReply {
    Canonical,
    Unsupported,
    Dashboard(Option<u64>),
}

async fn spawn_ws_only_gateway(
    server_requests: Vec<Value>,
    approval: ApprovalReply,
) -> (String, FrameLog) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: FrameLog = Arc::new(Mutex::new(Vec::new()));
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
                "params": {"session_authority": !matches!(approval, ApprovalReply::Dashboard(_))}
            });
            if ws
                .send(Message::Text(format!("{ready}\n").into()))
                .await
                .is_err()
            {
                continue;
            }
            for srq in &server_requests {
                let _ = ws.send(Message::Text(format!("{srq}\n").into())).await;
            }
            while let Some(Ok(Message::Text(txt))) = ws.next().await {
                for frame in parse_ndjson_frames(&txt).unwrap() {
                    match frame {
                        IncomingFrame::ServerRequest(req) => {
                            let params = req.params.clone().unwrap_or(Value::Null);
                            recorded
                                .lock()
                                .unwrap()
                                .push(RecordedFrame::Rpc(req.method.clone(), params));
                            let resp = match req.method.as_str() {
                                "approval.respond"
                                    if matches!(approval, ApprovalReply::Unsupported) =>
                                {
                                    RpcResponse::err(req.id, -32601, "unsupported", None)
                                }
                                "approval.respond"
                                    if matches!(approval, ApprovalReply::Dashboard(_)) =>
                                {
                                    match approval {
                                        ApprovalReply::Dashboard(Some(n)) => {
                                            RpcResponse::ok(req.id, json!({"resolved":n}))
                                        }
                                        _ => RpcResponse::err(
                                            req.id,
                                            5004,
                                            "approval unavailable",
                                            None,
                                        ),
                                    }
                                }
                                "approval.respond" | "clarify.respond" => {
                                    RpcResponse::ok(req.id, json!({"ok": true}))
                                }
                                "profiles.list" | "session.list" | "subagent.list" => {
                                    RpcResponse::ok(req.id, json!([]))
                                }
                                _ => RpcResponse::err(req.id, -32601, "unused", None),
                            };
                            let _ = ws
                                .send(Message::Text(resp.to_ndjson_line().unwrap().into()))
                                .await;
                        }
                        IncomingFrame::Response(resp) => {
                            recorded.lock().unwrap().push(RecordedFrame::ServerResponse(
                                resp.id.to_key(),
                                resp.result.unwrap_or(Value::Null),
                            ));
                        }
                        IncomingFrame::Notification(_) => {}
                    }
                }
            }
        }
    });

    (format!("http://{addr}"), log)
}

async fn spawn_http_waiting_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let paths = Arc::new(Mutex::new(Vec::new()));
    let paths_clone = Arc::clone(&paths);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let paths = Arc::clone(&paths_clone);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or_default();
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                paths.lock().unwrap().push(path.to_string());
                let body = r#"{"status":"answered"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    (format!("http://{addr}"), paths)
}

async fn setup_engine() -> Arc<HomiesEngine> {
    let dir = tempdir().unwrap();
    let store =
        LocalIndexStore::open_at(dir.path().join("index.sqlite3"), MasterKey::generate()).unwrap();
    let eng = HomiesEngine::new(
        Arc::new(MemoryKeyStore::new()),
        store,
        MasterKey::generate(),
    )
    .unwrap();
    std::mem::forget(dir);
    Arc::new(eng)
}

async fn attach_ws_gateway(engine: &Arc<HomiesEngine>, gw_id: &str, ws_url: &str, http_url: &str) {
    let ep_ws = AgentEndpoint::new(gw_id, "GW", ws_url);
    let http_ws = GatewayHttpClient::new(ep_ws, GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http_ws, &WsAuth::Token(String::new()))
        .await
        .unwrap();

    let ep = AgentEndpoint::new(gw_id, "GW", http_url);
    let http = GatewayHttpClient::new(ep.clone(), GatewayCredentials::default()).unwrap();
    engine.fleet.lock().unwrap().upsert(ep).unwrap();
    engine.state.write().await.gateways.insert(
        gw_id.to_string(),
        GatewayRuntimeState {
            endpoint_id: gw_id.to_string(),
            connected: true,
            session_authority: ws.is_session_authority(),
            instance_id: Some("inst-1".into()),
            ..Default::default()
        },
    );
    let mut rx = ws.subscribe();
    let eng = Arc::clone(engine);
    let gid = gw_id.to_string();
    let ws_task = tokio::spawn(async move {
        while let Ok(ev) = rx.recv().await {
            eng.handle_ws_event(&gid, ev).await;
        }
    });
    engine.connections.lock().await.insert(
        gw_id.to_string(),
        ConnectedGateway {
            http,
            ws,
            ws_task,
            sync_lock: Default::default(),
            display_name: "GW".to_string(),
        },
    );
}

#[tokio::test]
async fn ws_only_gateway_answers_approval_clarify_sudo_secret_idempotently() {
    let engine = setup_engine().await;
    let requests = vec![
        json!({"jsonrpc": "2.0", "id": "srq-1", "method": "approval.request", "params": {
            "kind": "approval", "session_id": "s1", "prompt_id": "appr-1", "prompt": "Allow ls?"
        }}),
        json!({"jsonrpc": "2.0", "id": "srq-2", "method": "clarify.request", "params": {
            "kind": "clarify", "session_id": "s1", "prompt_id": "clar-1", "prompt": "Env?"
        }}),
        json!({"jsonrpc": "2.0", "id": "srq-3", "method": "sudo.request", "params": {
            "kind": "sudo", "session_id": "s1", "prompt": "Sudo password?"
        }}),
        json!({"jsonrpc": "2.0", "id": "srq-4", "method": "secret.request", "params": {
            "kind": "secret", "session_id": "s1", "prompt": "API secret?"
        }}),
    ];
    let (ws_url, log) = spawn_ws_only_gateway(requests, ApprovalReply::Canonical).await;
    let mut chat = DirectChatRecord::new("dm:inst-1:s1", "gw", "s1", "Chat");
    chat.execution_generation = 5;
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert("dm:inst-1:s1".into(), chat);
    // Closed port for HTTP proves Conduit HTTP is never required.
    attach_ws_gateway(&engine, "gw", &ws_url, "http://127.0.0.1:9").await;

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if engine.state.read().await.waiting_items.len() == 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    for (id, choice, ans) in [
        ("ws:gw:srq-1", "once", None),
        ("ws:gw:srq-2", "prod", Some("prod")),
        ("ws:gw:srq-3", "pw", Some("pw")),
        ("ws:gw:srq-4", "tok", Some("tok")),
    ] {
        for _ in 0..2 {
            engine
                .dispatch(CoreCommand::RespondWaiting {
                    item_id: id.into(),
                    choice: choice.into(),
                    answer_text: ans.map(str::to_string),
                })
                .await
                .unwrap();
        }
    }

    assert!(engine.state.read().await.waiting_items.is_empty());
    let frames = log.lock().unwrap().clone();
    let appr_count = frames
        .iter()
        .filter(|f| matches!(f, RecordedFrame::Rpc(m, p) if m == "approval.respond" && p["prompt_id"] == "appr-1" && p["execution_generation"] == 5))
        .count();
    let clar_count = frames
        .iter()
        .filter(|f| matches!(f, RecordedFrame::Rpc(m, p) if m == "clarify.respond" && p["prompt_id"] == "clar-1" && p["answer"] == "prod"))
        .count();
    let srq3_count = frames
        .iter()
        .filter(|f| matches!(f, RecordedFrame::ServerResponse(id, v) if id == "srq-3" && v["value"] == "pw"))
        .count();
    let srq4_count = frames
        .iter()
        .filter(|f| matches!(f, RecordedFrame::ServerResponse(id, v) if id == "srq-4" && v["value"] == "tok"))
        .count();
    assert_eq!(
        (appr_count, clar_count, srq3_count, srq4_count),
        (1, 1, 1, 1)
    );
}

#[tokio::test]
async fn polled_http_waiting_item_falls_back_to_conduit_http() {
    let engine = setup_engine().await;
    let (ws_url, log) = spawn_ws_only_gateway(Vec::new(), ApprovalReply::Unsupported).await;
    let (http_url, http_paths) = spawn_http_waiting_server().await;
    attach_ws_gateway(&engine, "gw", &ws_url, &http_url).await;

    let wr: homies_hermes::WaitingResponse = serde_json::from_value(json!({
        "ok": true,
        "waiting": [{
            "id": "http-1",
            "kind": "approval",
            "session_ids": ["s1"],
            "title": "Approve",
            "summary": "Run script?"
        }]
    }))
    .unwrap();
    {
        let mut st = engine.state.write().await;
        st.gateways.get_mut("gw").unwrap().waiting_raw = Some(wr);
        let fleet = engine.fleet.lock().unwrap().clone();
        st.recompute_unified_rooms(&fleet);
    }

    engine
        .dispatch(CoreCommand::RespondWaiting {
            item_id: "direct:gw:http-1".into(),
            choice: "once".into(),
            answer_text: None,
        })
        .await
        .unwrap();

    assert!(log
        .lock()
        .unwrap()
        .iter()
        .any(|f| matches!(f, RecordedFrame::Rpc(m, _) if m == "approval.respond")));
    assert!(http_paths
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.contains("/calls/waiting/answer")));

    // WS-originated items must never fall back to Conduit HTTP.
    let before_http = http_paths.lock().unwrap().len();
    let req = ServerPromptRequest {
        id: "srq-9".into(),
        kind: ServerPromptKind::Approval,
        prompt: "WS only".into(),
        options: vec!["once".into()],
        metadata: json!({"session_id": "s1", "prompt_id": "ws-only"}),
    };
    let mut view =
        crate::direct_waiting::server_request_to_waiting_item_for_gateway("gw", "GW", &req, None);
    view.metadata
        .as_object_mut()
        .unwrap()
        .remove("server_request_id");
    engine.state.write().await.waiting_items.push(view);
    let err = engine
        .dispatch(CoreCommand::RespondWaiting {
            item_id: "ws:gw:srq-9".into(),
            choice: "once".into(),
            answer_text: None,
        })
        .await;
    assert!(err.is_err());
    assert_eq!(http_paths.lock().unwrap().len(), before_http);
}
#[tokio::test]
async fn dashboard_approval_requires_one_resolution_and_never_retries_service_errors() {
    for resolved in [Some(0), Some(1), None] {
        let engine = setup_engine().await;
        let (url, log) = spawn_ws_only_gateway(vec![], ApprovalReply::Dashboard(resolved)).await;
        attach_ws_gateway(&engine, "gw", &url, "http://127.0.0.1:9").await;
        let req = serde_json::from_value(
            json!({"jsonrpc":"2.0","id":"srq-approval","method":"approval","params":{
                "session_id":"s1","request_id":"approval-qa","choices":["once","deny"]
            }}),
        )
        .unwrap();
        engine
            .handle_ws_event("gw", homies_hermes::events::server_request_to_event(req))
            .await;
        let item = engine.state.read().await.waiting_items[0].clone();
        let result = engine
            .dispatch(CoreCommand::RespondWaiting {
                item_id: item.id,
                choice: "deny".into(),
                answer_text: None,
            })
            .await;
        // A round trip drains earlier writes, including a mistaken second response.
        let ws = engine.clone_ws("gw").await.unwrap();
        let _ = ws.session_resume("s1", None).await;
        let st = engine.state.read().await;
        let frames = log.lock().unwrap();
        let accepted = resolved == Some(1);
        assert_eq!(result.is_ok(), accepted);
        assert_eq!(st.waiting_items.is_empty(), accepted);
        assert_eq!(st.gateways["gw"].live_server_requests.is_empty(), accepted);
        let decisions: Vec<_> = frames
            .iter()
            .filter(|f| {
                matches!(f, RecordedFrame::ServerResponse(..))
                    || matches!(f,RecordedFrame::Rpc(m,_) if m=="approval.respond")
            })
            .collect();
        assert!(
            matches!(decisions.as_slice(), [RecordedFrame::Rpc(_,p)] if p["request_id"]=="approval-qa" && p["choice"]=="deny")
        );
    }
}
