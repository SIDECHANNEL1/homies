//! Unit and loopback-mock tests for authoritative turn reconciliation and submit timeouts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayClient, GatewayConfig, GatewayCredentials,
    GatewayHttpClient, IncomingFrame, PromptOutcome, PromptReceipt, RpcResponse, WsAuth,
};
use homies_security::{MasterKey, MemoryKeyStore};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::dto::CoreCommand;
use crate::engine::{ConnectedGateway, HomiesEngine};
use crate::state::GatewayRuntimeState;
use crate::store::LocalIndexStore;
use crate::store_intents::OutboundIntentStatus;

type RpcLog = Arc<Mutex<Vec<(String, Value)>>>;

async fn spawn_reconcile_gateway<F>(drop_submit_reply: bool, mut handler: F) -> (String, RpcLog)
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
                "params": {"session_authority": true, "replay_epoch": "ep-1"}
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
                        if req.method == "prompt.submit" && drop_submit_reply {
                            continue;
                        }
                        let resp = match handler(&req.method, &params) {
                            Ok(val) => RpcResponse::ok(req.id, val),
                            Err((code, msg)) => RpcResponse::err(req.id, code, msg, None),
                        };
                        if ws
                            .send(Message::Text(resp.to_ndjson_line().unwrap().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
    });

    (format!("http://{addr}"), log)
}

async fn setup_engine(request_timeout_ms: u64) -> Arc<HomiesEngine> {
    let dir = tempdir().unwrap();
    let store =
        LocalIndexStore::open_at(dir.path().join("index.sqlite3"), MasterKey::generate()).unwrap();
    let mut eng = HomiesEngine::new(
        Arc::new(MemoryKeyStore::new()),
        store,
        MasterKey::generate(),
    )
    .unwrap();
    let cfg = GatewayConfig {
        request_timeout: Duration::from_millis(request_timeout_ms),
        ..Default::default()
    };
    eng.gateway_client = GatewayClient::with_config(cfg).unwrap();
    std::mem::forget(dir);
    Arc::new(eng)
}

async fn attach_gw(engine: &Arc<HomiesEngine>, gw_id: &str, url: &str) {
    let ep = AgentEndpoint::new(gw_id, "Mock", url);
    let http = GatewayHttpClient::new(ep.clone(), GatewayCredentials::default()).unwrap();
    let ws = engine
        .gateway_client
        .connect_with_http(&http, &WsAuth::Token(String::new()))
        .await
        .unwrap();
    engine.fleet.lock().unwrap().upsert(ep).unwrap();
    engine.state.write().await.gateways.insert(
        gw_id.to_string(),
        GatewayRuntimeState {
            endpoint_id: gw_id.to_string(),
            connected: true,
            session_authority: true,
            instance_id: Some("inst-1".to_string()),
            replay_epoch: Some("ep-1".to_string()),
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
            display_name: "Mock".to_string(),
        },
    );
}

#[test]
fn non_terminal_receipt_never_clears_running() {
    for (outcome, status) in [
        (PromptOutcome::Running, "running"),
        (PromptOutcome::Queued, "queued"),
        (PromptOutcome::Other("waiting".into()), "waiting"),
    ] {
        let mut chat = DirectChatRecord::new("dm:inst:s1", "gw", "s1", "Chat");
        chat.running = true;
        chat.active_admission_id = Some("adm-1".into());
        chat.streaming_text = "partial".into();
        let receipt = PromptReceipt {
            admission_id: Some("adm-1".into()),
            outcome: outcome.clone(),
            status: Some(status.into()),
            ..Default::default()
        };
        let res = reconcile_direct_turn(&mut chat, &[], Some(&receipt), 500);
        assert!(res.state.is_open(), "{status}");
        assert!(chat.running, "running must stay true for {status}");
        assert_eq!(chat.streaming_text, "partial");
        assert_eq!(chat.active_admission_id.as_deref(), Some("adm-1"));
    }

    let mut no_receipt = DirectChatRecord::new("dm:inst:s1", "gw", "s1", "Chat");
    no_receipt.running = true;
    no_receipt.active_admission_id = Some("adm-2".into());
    let res = reconcile_direct_turn(&mut no_receipt, &[], None, 500);
    assert!(matches!(res.state, AuthoritativeTurnState::Running { .. }));
    assert!(no_receipt.running);
}

#[test]
fn replayed_deltas_and_terminal_receipt_seal_turn_idempotently() {
    let mut chat = DirectChatRecord::new("dm:inst:s1", "gw", "s1", "Chat");
    chat.running = true;
    chat.active_admission_id = Some("adm-1".into());
    chat.last_event_seq = 5;

    let raw = json!({
        "events": [
            {"seq": 5, "type": "message.delta", "payload": {"text": "duplicate"}},
            {"seq": 6, "type": "message.start", "payload": {"run_id": "run-1"}},
            {"seq": 7, "type": "message.delta", "payload": {"run_id": "run-1", "text": "hello "}},
            {"seq": 8, "type": "tool.call", "payload": {"run_id": "run-1", "call_id": "c1", "name": "bash", "arguments": {"cmd": "ls"}}},
            {"seq": 9, "type": "tool.result", "payload": {"run_id": "run-1", "call_id": "c1", "name": "bash", "output": "ok", "is_error": false}},
            {"seq": 10, "type": "message.delta", "payload": {"run_id": "run-1", "text": "world"}}
        ]
    });
    let replayed = parse_replay_events(&raw);
    assert_eq!(replayed.len(), 6);

    let receipt = PromptReceipt {
        admission_id: Some("adm-1".into()),
        outcome: PromptOutcome::Completed,
        assistant_row_id: Some(77),
        ..Default::default()
    };
    let res = reconcile_direct_turn(&mut chat, &replayed, Some(&receipt), 600);
    assert_eq!(
        res.state,
        AuthoritativeTurnState::Completed {
            assistant_row_id: Some(77)
        }
    );
    assert!(!chat.running);
    assert!(chat.active_admission_id.is_none());
    assert_eq!(chat.last_event_seq, 10);
    assert_eq!(chat.messages.len(), 1);
    assert_eq!(chat.messages[0].text, "hello world");
    assert_eq!(chat.messages[0].tool_events.len(), 1);
}

#[tokio::test]
async fn submit_timeout_queries_receipt_and_keeps_turn_open_until_terminal() {
    let engine = setup_engine(120).await;
    let receipt_phase = Arc::new(Mutex::new(0usize));
    let phase_clone = Arc::clone(&receipt_phase);
    let (url, log) = spawn_reconcile_gateway(true, move |method, _| match method {
        "prompt.submit" => Ok(json!({"admission_id": "adm-late", "status": "running"})),
        "prompt.receipt" => {
            let mut n = phase_clone.lock().unwrap();
            *n += 1;
            if *n == 1 {
                Ok(json!({
                    "admission_id": "adm-late",
                    "submission_id": "intent-timeout",
                    "status": "running",
                    "outcome": "running"
                }))
            } else {
                Ok(json!({
                    "admission_id": "adm-late",
                    "submission_id": "intent-timeout",
                    "status": "completed",
                    "result": {"outcome": "completed", "user_row_id": 10, "assistant_row_id": 11}
                }))
            }
        }
        "session.resume" => {
            Ok(json!({"session_id": "rt-1", "replay_epoch": "ep-1", "running": false}))
        }
        "session.events.since" => Ok(json!({"events": [
            {"seq": 2, "type": "message.delta", "payload": {"text": "streamed answer"}}
        ]})),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_gw(&engine, "gw", &url).await;

    let conv_id = "dm:inst-1:s-1".to_string();
    let mut chat = DirectChatRecord::new(&conv_id, "gw", "s-1", "Chat");
    chat.runtime_session_id = Some("rt-1".into());
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert(conv_id.clone(), chat);

    engine
        .dispatch(CoreCommand::SendMessage {
            conversation_id: conv_id.clone(),
            text: "hi".into(),
            thread_id: None,
            model: None,
            reasoning_effort: None,
            attachments: Vec::new(),
            intent_id: Some("intent-timeout".into()),
        })
        .await
        .unwrap();

    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats[&conv_id];
        assert!(chat.running, "timeout with running receipt keeps running");
        assert_eq!(chat.active_admission_id.as_deref(), Some("adm-late"));
        assert_ne!(chat.messages[0].delivery_status.as_deref(), Some("failed"));
        assert_eq!(
            st.open_intents["intent-timeout"].payload.status,
            OutboundIntentStatus::Admitted
        );
    }

    // Reconciling once the gateway receipt is terminal seals the turn and retires the open intent.
    let final_state = engine
        .reconcile_chat_with_ws(&conv_id, &engine.clone_ws("gw").await.unwrap())
        .await
        .unwrap();
    assert_eq!(
        final_state,
        AuthoritativeTurnState::Completed {
            assistant_row_id: Some(11)
        }
    );
    let st = engine.state.read().await;
    assert!(!st.direct_chats[&conv_id].running);
    assert!(st.direct_chats[&conv_id].active_admission_id.is_none());
    assert!(!st.open_intents.contains_key("intent-timeout"));
    assert!(log
        .lock()
        .unwrap()
        .iter()
        .any(|(m, _)| m == "prompt.receipt"));
}

#[tokio::test]
async fn reconnect_resumes_replays_events_since_and_reconciles_receipt() {
    let engine = setup_engine(2_000).await;
    let (url, log) = spawn_reconcile_gateway(false, |method, params| match method {
        "session.resume" => Ok(json!({
            "session_id": "rt-2",
            "replay_epoch": "ep-1",
            "execution_generation": 9,
            "running": true
        })),
        "session.events.since" => {
            assert_eq!(params["last_sequence"], 4);
            Ok(json!({"events": [
                {"seq": 5, "type": "message.delta", "payload": {"text": "part 2"}}
            ]}))
        }
        "prompt.receipt" => Ok(json!({
            "admission_id": "adm-r",
            "status": "running",
            "outcome": "running"
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_gw(&engine, "gw", &url).await;

    let conv_id = "dm:inst-1:s-2".to_string();
    let mut chat = DirectChatRecord::new(&conv_id, "gw", "s-2", "Chat");
    chat.running = true;
    chat.needs_resubscribe = true;
    chat.last_event_seq = 4;
    chat.replay_epoch = Some("ep-1".into());
    chat.active_admission_id = Some("adm-r".into());
    chat.streaming_text = "part 1 ".into();
    engine
        .state
        .write()
        .await
        .direct_chats
        .insert(conv_id.clone(), chat);

    engine.reconcile_gateway_sessions("gw").await.unwrap();
    let st = engine.state.read().await;
    let chat = &st.direct_chats[&conv_id];
    assert!(chat.running);
    assert!(!chat.needs_resubscribe);
    assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-2"));
    assert_eq!(chat.streaming_text, "part 1 part 2");
    assert_eq!(chat.last_event_seq, 5);

    let methods: Vec<String> = log.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
    assert_eq!(
        methods,
        ["session.resume", "session.events.since", "prompt.receipt"]
    );
}

#[path = "turn_recovery_test.rs"]
mod recovery;
