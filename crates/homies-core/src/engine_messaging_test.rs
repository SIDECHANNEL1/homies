//! Offline engine tests for outbound intent persistence, deduplication, retry, and receipt reconciliation.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayCredentials, GatewayHttpClient, IncomingFrame,
    RpcResponse, WsAuth,
};
use homies_security::{MasterKey, MemoryKeyStore};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::dto::{CoreCommand, RoomTransportKind};
use crate::engine::ConnectedGateway;
use crate::room_aggregator::UnifiedRoomState;
use crate::state::{DirectChatRecord, GatewayRuntimeState};
use crate::store::LocalIndexStore;

type RpcLog = Arc<Mutex<Vec<(String, Value)>>>;

async fn spawn_mock_gateway<F>(mut handler: F) -> (String, RpcLog)
where
    F: FnMut(&str, &Value) -> std::result::Result<Value, (i64, String)> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: RpcLog = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            // Echo the client's requested subprotocol, as a real Hermes gateway does.
            let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                if let Some(proto) = req.headers().get("sec-websocket-protocol") {
                    if let Ok(value) = proto.to_str() {
                        let first = value.split(',').next().unwrap_or("").trim();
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
                        if req.method == "prompt.submit"
                            && params.get("text") == Some(&json!("slow"))
                        {
                            tokio::time::sleep(Duration::from_millis(30)).await;
                        }
                        recorded
                            .lock()
                            .unwrap()
                            .push((req.method.clone(), params.clone()));
                        let resp = match handler(&req.method, &params) {
                            Ok(val) => RpcResponse::ok(req.id, val),
                            Err((code, msg)) => RpcResponse::err(req.id, code, msg, None),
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

async fn attach_mock_gateway(engine: &Arc<HomiesEngine>, gateway_id: &str, base_http_url: &str) {
    let ep = AgentEndpoint::new(gateway_id, "Mock GW", base_http_url);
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
            gateway_id.to_string(),
            GatewayRuntimeState {
                endpoint_id: gateway_id.to_string(),
                connected: true,
                session_authority: true,
                instance_id: Some("inst-1".to_string()),
                ..Default::default()
            },
        );
    }
    engine.connections.lock().await.insert(
        gateway_id.to_string(),
        ConnectedGateway {
            http,
            ws,
            ws_task: tokio::spawn(async {}),
            sync_lock: Default::default(),
            display_name: "Mock GW".to_string(),
        },
    );
}

async fn seed_direct_chat(
    engine: &HomiesEngine,
    gateway_id: &str,
    session_id: &str,
    runtime_sid: Option<&str>,
    profile: Option<&str>,
) -> String {
    let conv_id = format!("dm:inst-1:{session_id}");
    let mut chat = DirectChatRecord::new(&conv_id, gateway_id, session_id, "Chat");
    chat.runtime_session_id = runtime_sid.map(str::to_string);
    chat.profile = profile.map(str::to_string);
    chat.execution_generation = 4;
    let mut st = engine.state.write().await;
    st.direct_chats.insert(conv_id.clone(), chat);
    st.open_conversation_id = Some(conv_id.clone());
    conv_id
}

fn send_cmd(conv_id: &str, text: &str, intent_id: &str) -> CoreCommand {
    CoreCommand::SendMessage {
        conversation_id: conv_id.to_string(),
        text: text.to_string(),
        thread_id: None,
        model: None,
        reasoning_effort: None,
        attachments: Vec::new(),
        intent_id: Some(intent_id.to_string()),
    }
}

#[tokio::test]
async fn double_dispatch_with_same_intent_id_sends_one_rpc() {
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

    let (url, log) = spawn_mock_gateway(|method, _| match method {
        "prompt.submit" => Ok(json!({
            "admission_id": "adm-dup",
            "status": "running",
            "execution_generation": 1
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;
    let conv_id = seed_direct_chat(&engine, "gw", "s-1", Some("rt-1"), None).await;

    let (r1, r2) = tokio::join!(
        engine.dispatch(send_cmd(&conv_id, "slow", "intent-dup")),
        engine.dispatch(send_cmd(&conv_id, "slow", "intent-dup")),
    );
    assert!(r1.is_ok() && r2.is_ok());
    // A subsequent dispatch with the same already-admitted intent_id is also a no-op.
    assert!(engine
        .dispatch(send_cmd(&conv_id, "slow", "intent-dup"))
        .await
        .is_ok());

    let calls = log.lock().unwrap().clone();
    let submits: Vec<&Value> = calls
        .iter()
        .filter(|(m, _)| m == "prompt.submit")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(submits.len(), 1);
    assert_eq!(submits[0]["submission_id"], "intent-dup");
    assert_eq!(submits[0]["input_id"], "intent-dup");
}

#[tokio::test]
async fn pre_admission_failure_retry_reuses_submission_id_and_adopts_durable_session_id() {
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

    let attempt = Arc::new(Mutex::new(0usize));
    let attempt_clone = Arc::clone(&attempt);
    let (url, log) = spawn_mock_gateway(move |method, _| match method {
        "prompt.submit" => {
            let mut n = attempt_clone.lock().unwrap();
            *n += 1;
            if *n == 1 {
                Err((-32000, "transient failure".to_string()))
            } else {
                Ok(json!({
                    "admission_id": "adm-1",
                    "ref": {"session_id": "stored-42"},
                    "status": "running",
                    "execution_generation": 7
                }))
            }
        }
        "prompt.receipt" => Ok(json!({
            "admission_id": "adm-pre-0",
            "submission_id": "intent-pre",
            "status": "failed",
            "result": {
                "outcome": "failed",
                "failure_reason": "transient failure",
                "failure_retryable": true,
                "partial_side_effects": false
            }
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;
    let staged_conv = seed_direct_chat(&engine, "gw", "rt-staged", Some("rt-staged"), None).await;

    let first = engine
        .dispatch(send_cmd(&staged_conv, "hello world", "intent-pre"))
        .await;
    assert!(first.is_err());

    {
        let st = engine.state.read().await;
        let chat = &st.direct_chats[&staged_conv];
        assert!(!chat.running);
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].delivery_status.as_deref(), Some("failed"));
        assert_eq!(
            chat.messages[0].submission_id.as_deref(),
            Some("intent-pre")
        );
        let intent = &st.open_intents["intent-pre"];
        assert_eq!(intent.payload.status, OutboundIntentStatus::Submitting);
        assert_eq!(intent.payload.wire_id, "intent-pre");
    }

    engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: staged_conv.clone(),
            intent_id: "intent-pre".to_string(),
        })
        .await
        .unwrap();

    let calls = log.lock().unwrap().clone();
    let submits: Vec<&Value> = calls
        .iter()
        .filter(|(m, _)| m == "prompt.submit")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(submits.len(), 2);
    assert_eq!(submits[0]["submission_id"], "intent-pre");
    assert_eq!(submits[1]["submission_id"], "intent-pre");
    assert_eq!(submits[1]["input_id"], "intent-pre");

    let st = engine.state.read().await;
    let durable_conv = "dm:inst-1:stored-42";
    assert_eq!(st.resolve_direct_id(&staged_conv), durable_conv);
    assert_eq!(st.open_conversation_id.as_deref(), Some(durable_conv));
    let chat = &st.direct_chats[durable_conv];
    assert_eq!(chat.session_id, "stored-42");
    assert_eq!(chat.execution_generation, 7);
    assert_eq!(chat.messages[0].admission_id.as_deref(), Some("adm-1"));
    assert_eq!(chat.messages[0].delivery_status.as_deref(), Some("sent"));
    let intent = &st.open_intents["intent-pre"];
    assert_eq!(intent.conversation_id, durable_conv);
    assert_eq!(intent.payload.admission_id.as_deref(), Some("adm-1"));
}

#[tokio::test]
async fn restart_hydrates_open_intents_and_reuses_submission_id_on_retry() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("index.sqlite3");
    let key = MasterKey::generate();

    let (url1, _) = spawn_mock_gateway(|method, _| match method {
        "prompt.submit" => Err((-32000, "offline".to_string())),
        other => panic!("unexpected rpc {other}"),
    })
    .await;

    let conv_id;
    {
        let store1 = LocalIndexStore::open_at(&db_path, key.clone()).unwrap();
        let engine1 = Arc::new(
            HomiesEngine::new(Arc::new(MemoryKeyStore::new()), store1, key.clone()).unwrap(),
        );
        attach_mock_gateway(&engine1, "gw", &url1).await;
        // Genuine pre-send disconnected setup: close the active socket before sending.
        engine1
            .connections
            .lock()
            .await
            .get("gw")
            .unwrap()
            .ws
            .close()
            .await
            .unwrap();
        conv_id = seed_direct_chat(&engine1, "gw", "s-1", Some("rt-1"), None).await;
        assert!(engine1
            .dispatch(send_cmd(&conv_id, "survive restart", "intent-restart"))
            .await
            .is_err());
    }

    let (url2, log2) = spawn_mock_gateway(|method, _| match method {
        "prompt.submit" => Ok(json!({
            "admission_id": "adm-restarted",
            "status": "running",
            "execution_generation": 2
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;

    let store2 = LocalIndexStore::open_at(&db_path, key.clone()).unwrap();
    let engine2 =
        Arc::new(HomiesEngine::new(Arc::new(MemoryKeyStore::new()), store2, key).unwrap());
    let hydrated = engine2.open_intents().await;
    assert_eq!(hydrated.len(), 1);
    assert_eq!(hydrated[0].intent_id, "intent-restart");
    assert_eq!(hydrated[0].payload.wire_id, "intent-restart");
    assert_eq!(
        hydrated[0].payload.status,
        OutboundIntentStatus::FailedPreAdmission
    );

    attach_mock_gateway(&engine2, "gw", &url2).await;
    seed_direct_chat(&engine2, "gw", "s-1", Some("rt-1"), None).await;
    engine2
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: conv_id,
            intent_id: "intent-restart".to_string(),
        })
        .await
        .unwrap();

    let calls = log2.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "prompt.submit");
    assert_eq!(calls[0].1["submission_id"], "intent-restart");
}

#[tokio::test]
async fn post_admission_partial_turn_reconciles_receipt_and_never_auto_retries() {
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

    let (url, log) = spawn_mock_gateway(|method, _| match method {
        "prompt.submit" => Ok(json!({
            "admission_id": "adm-partial",
            "status": "running",
            "execution_generation": 3
        })),
        "prompt.receipt" => Ok(json!({
            "admission_id": "adm-partial",
            "status": "failed",
            "result": {
                "outcome": "failed",
                "failure_reason": "tool failed midway",
                "failure_retryable": false,
                "partial_side_effects": true,
                "user_row_id": 12
            }
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;
    let conv_id = seed_direct_chat(&engine, "gw", "s-1", Some("rt-1"), None).await;

    engine
        .dispatch(send_cmd(&conv_id, "run tool", "intent-partial"))
        .await
        .unwrap();

    let retry1 = engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: conv_id.clone(),
            intent_id: "intent-partial".to_string(),
        })
        .await;
    assert!(retry1.is_err());

    let retry2 = engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: conv_id.clone(),
            intent_id: "intent-partial".to_string(),
        })
        .await;
    assert!(retry2.is_err());

    let calls = log.lock().unwrap().clone();
    let submit_count = calls.iter().filter(|(m, _)| m == "prompt.submit").count();
    let receipt_count = calls.iter().filter(|(m, _)| m == "prompt.receipt").count();
    assert_eq!(submit_count, 1, "partial admission must never re-submit");
    assert_eq!(receipt_count, 1);

    let st = engine.state.read().await;
    let intent = &st.open_intents["intent-partial"];
    assert_eq!(intent.payload.status, OutboundIntentStatus::FailedPartial);
    assert!(intent.payload.partial_side_effects);
    assert!(!st.direct_chats[&conv_id].running);
}

#[tokio::test]
async fn group_send_retry_reuses_stable_event_id() {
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

    let attempt = Arc::new(Mutex::new(0usize));
    let attempt_clone = Arc::clone(&attempt);
    let (url, log) = spawn_mock_gateway(move |method, params| match method {
        "groups.send" => {
            let mut n = attempt_clone.lock().unwrap();
            *n += 1;
            if *n == 1 {
                Err((-32000, "temporary group error".to_string()))
            } else {
                Ok(json!({
                    "event": {
                        "room_id": "r1",
                        "seq": 1,
                        "event_id": params["event_id"],
                        "kind": "message.user",
                        "payload": {"text": "hello room"}
                    },
                    "accepted": true
                }))
            }
        }
        "groups.state" => Ok(json!({
            "room": {"room_id": "r1", "name": "Room 1"}
        })),
        "groups.log" => Ok(json!({
            "events": [],
            "cursor": 0,
            "latest_seq": 1,
            "has_more": false
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;

    engine.state.write().await.rooms.push(UnifiedRoomState {
        key: "gw:r1".into(),
        room_id: "r1".into(),
        name: "Room 1".into(),
        authority_gateway_id: Some("gw".into()),
        transport: RoomTransportKind::HostRpc,
        primary_gateway_id: "gw".into(),
        host_gateway_id: Some("gw".into()),
        copy_gateway_id: None,
        copy_link_id: None,
        participating_gateway_ids: vec!["gw".into()],
        gateway_labels: vec!["Mock GW".into()],
        subject_mismatch_notice: None,
        is_own_fleet: true,
        members: Vec::new(),
        working: false,
        blocked: false,
        latest_seq: 0,
        updated_at: 0,
        disbanded: false,
    });

    assert!(engine
        .dispatch(send_cmd("room:r1", "hello room", "grp-1"))
        .await
        .is_err());

    engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: "room:r1".into(),
            intent_id: "grp-1".into(),
        })
        .await
        .unwrap();

    let calls = log.lock().unwrap().clone();
    let sends: Vec<&Value> = calls
        .iter()
        .filter(|(m, _)| m == "groups.send")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0]["event_id"], "u-grp-1");
    assert_eq!(sends[1]["event_id"], "u-grp-1");
    assert!(engine.open_intents().await.is_empty());
}

#[tokio::test]
async fn stop_conversation_passes_profile_on_session_interrupt() {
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

    let (url, log) = spawn_mock_gateway(|method, _| match method {
        "session.interrupt" => Ok(json!({"ok": true})),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;
    let conv_id = seed_direct_chat(&engine, "gw", "s-1", Some("rt-9"), Some("yumeko")).await;

    engine
        .dispatch(CoreCommand::StopConversation {
            conversation_id: conv_id,
        })
        .await
        .unwrap();

    let calls = log.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "session.interrupt");
    assert_eq!(
        calls[0].1,
        json!({
            "session_id": "rt-9",
            "execution_generation": 4,
            "profile": "yumeko",
        })
    );
}

#[tokio::test]
async fn cancel_queued_prompt_is_idempotent() {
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

    let attempt = Arc::new(Mutex::new(0usize));
    let attempt_clone = Arc::clone(&attempt);
    let (url, log) = spawn_mock_gateway(move |method, _| match method {
        "prompt.submit" => Ok(json!({
            "admission_id": "adm-q",
            "status": "queued",
            "execution_generation": 2
        })),
        "prompt.cancel" => {
            let mut n = attempt_clone.lock().unwrap();
            *n += 1;
            if *n == 1 {
                Ok(json!({"status": "cancelled"}))
            } else {
                Err((-32000, "already_cancelled".to_string()))
            }
        }
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;
    let conv_id = seed_direct_chat(&engine, "gw", "s-1", Some("rt-1"), None).await;

    engine
        .dispatch(send_cmd(&conv_id, "queued msg", "intent-q"))
        .await
        .unwrap();
    assert_eq!(
        engine.open_intents().await[0].payload.status,
        OutboundIntentStatus::Queued
    );

    engine
        .dispatch(CoreCommand::CancelQueuedPrompt {
            conversation_id: conv_id.clone(),
            admission_id: "adm-q".into(),
        })
        .await
        .unwrap();
    assert!(engine.open_intents().await.is_empty());

    // A repeat cancel encountering `already_cancelled` also succeeds idempotently.
    engine
        .dispatch(CoreCommand::CancelQueuedPrompt {
            conversation_id: conv_id,
            admission_id: "adm-q".into(),
        })
        .await
        .unwrap();

    let cancels = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _)| m == "prompt.cancel")
        .count();
    assert_eq!(cancels, 2);
}

#[tokio::test]
async fn timed_out_intent_settles_from_receipt_despite_not_retryable_flag() {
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

    let (url, log) = spawn_mock_gateway(|method, _| match method {
        "prompt.receipt" => Ok(json!({
            "admission_id": "adm-timeout",
            "status": "running",
            "result": {"outcome": "running", "partial_side_effects": false}
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;
    let conv_id = seed_direct_chat(&engine, "gw", "s-1", Some("rt-1"), None).await;

    // The state `handle_submit_timeout` persists when the first receipt lookup
    // finds nothing: Submitting with `failure_retryable = Some(false)` and no
    // admission id. A retry must still consult the receipt before rejecting.
    let intent = OutboundIntent {
        intent_id: "intent-timeout".to_string(),
        kind: OutboundIntentKind::DirectSend,
        conversation_id: conv_id.clone(),
        payload: OutboundIntentPayload {
            status: OutboundIntentStatus::Submitting,
            gateway_id: Some("gw".to_string()),
            wire_id: "intent-timeout".to_string(),
            text: "hello".to_string(),
            failure_reason: Some("prompt.submit timed out; outcome is uncertain".to_string()),
            failure_retryable: Some(false),
            ..Default::default()
        },
        updated_at: 1,
    };
    engine.persist_intent(&intent).await.unwrap();

    engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: conv_id.clone(),
            intent_id: "intent-timeout".to_string(),
        })
        .await
        .unwrap();

    let calls = log.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "prompt.receipt");

    let st = engine.state.read().await;
    let settled = &st.open_intents["intent-timeout"];
    assert_eq!(settled.payload.status, OutboundIntentStatus::Admitted);
    // The receipt's admission id is recorded on the intent for later retries.
    assert_eq!(settled.payload.admission_id.as_deref(), Some("adm-timeout"));
}

#[tokio::test]
async fn group_send_retry_verifies_and_resends_on_the_recorded_route() {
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

    let attempt = Arc::new(Mutex::new(0usize));
    let attempt_clone = Arc::clone(&attempt);
    let (url, log) = spawn_mock_gateway(move |method, params| match method {
        "groups.send" => {
            let mut n = attempt_clone.lock().unwrap();
            *n += 1;
            if *n == 1 {
                Err((-32000, "temporary group error".to_string()))
            } else {
                Ok(json!({
                    "event": {
                        "room_id": "r1",
                        "seq": 1,
                        "event_id": params["event_id"],
                        "kind": "message.user",
                        "payload": {"text": "hello room"}
                    },
                    "accepted": true
                }))
            }
        }
        "groups.state" => Ok(json!({
            "room": {"room_id": "r1", "name": "Room 1"}
        })),
        "groups.log" => Ok(json!({
            "events": [],
            "cursor": 0,
            "latest_seq": 1,
            "has_more": false
        })),
        other => panic!("unexpected rpc {other}"),
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;

    {
        let mut st = engine.state.write().await;
        st.rooms.push(UnifiedRoomState {
            key: "gw:r1".into(),
            room_id: "r1".into(),
            name: "Room 1".into(),
            authority_gateway_id: Some("gw".into()),
            transport: RoomTransportKind::HostRpc,
            primary_gateway_id: "gw".into(),
            host_gateway_id: Some("gw".into()),
            copy_gateway_id: None,
            copy_link_id: None,
            participating_gateway_ids: vec!["gw".into()],
            gateway_labels: vec!["Mock GW".into()],
            subject_mismatch_notice: None,
            is_own_fleet: true,
            members: Vec::new(),
            working: false,
            blocked: false,
            latest_seq: 0,
            updated_at: 0,
            disbanded: false,
        });
        st.gateways
            .get_mut("gw")
            .unwrap()
            .hosted_room_owners
            .insert(
                "r1".to_string(),
                crate::state::HostedRoomOwner::Profile(Some("work".to_string())),
            );
    }

    assert!(engine
        .dispatch(send_cmd("room:r1", "hello room", "grp-route"))
        .await
        .is_err());

    // The failed attempt recorded its route on the intent.
    {
        let st = engine.state.read().await;
        let intent = &st.open_intents["grp-route"];
        assert_eq!(intent.payload.status, OutboundIntentStatus::Submitting);
        assert_eq!(intent.payload.failure_retryable, None);
        assert!(intent.payload.profile_bound);
        assert_eq!(intent.payload.profile.as_deref(), Some("work"));
    }

    // The room's owner changes before the retry runs.
    engine
        .state
        .write()
        .await
        .gateways
        .get_mut("gw")
        .unwrap()
        .hosted_room_owners
        .insert(
            "r1".to_string(),
            crate::state::HostedRoomOwner::Profile(Some("other".to_string())),
        );

    engine
        .dispatch(CoreCommand::RetrySubmission {
            conversation_id: "room:r1".into(),
            intent_id: "grp-route".into(),
        })
        .await
        .unwrap();

    let calls = log.lock().unwrap().clone();
    let sends: Vec<&Value> = calls
        .iter()
        .filter(|(m, _)| m == "groups.send")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(sends.len(), 2);
    assert!(sends.iter().all(|p| p["profile"] == "work"));
    let logs: Vec<&Value> = calls
        .iter()
        .filter(|(m, _)| m == "groups.log")
        .map(|(_, p)| p)
        .collect();
    // The verification scan ran on the recorded route, not the new owner.
    assert_eq!(logs[0]["profile"], "work");
    assert!(engine.open_intents().await.is_empty());
}

#[tokio::test]
async fn stored_unscoped_owner_is_rejected_once_gateway_has_multiple_profiles() {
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
    let (url, _log) = spawn_mock_gateway(|method, _| panic!("unexpected rpc {method}")).await;
    attach_mock_gateway(&engine, "gw", &url).await;

    let profile = |name: &str| homies_hermes::ProfileInfo {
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
    };
    {
        let mut st = engine.state.write().await;
        let gw = st.gateways.get_mut("gw").unwrap();
        gw.profiles = vec![profile("default"), profile("work")];
        gw.hosted_room_owners.insert(
            "r1".to_string(),
            crate::state::HostedRoomOwner::Profile(None),
        );
    }
    // A stored `Profile(None)` owner must not bypass the multi-profile guard.
    assert!(engine.hosted_room_profile("gw", "r1").await.is_err());

    // On a single-profile gateway the same stored owner stays valid.
    engine
        .state
        .write()
        .await
        .gateways
        .get_mut("gw")
        .unwrap()
        .profiles = vec![profile("default")];
    assert_eq!(engine.hosted_room_profile("gw", "r1").await.unwrap(), None);
}
async fn spawn_async_mock_gateway<F, Fut>(handler: F) -> (String, RpcLog)
where
    F: Fn(String, Value) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = std::result::Result<Value, (i64, String)>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: RpcLog = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let recorded = Arc::clone(&recorded);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let Ok(ws) = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                    if let Some(proto) = req.headers().get("sec-websocket-protocol") {
                        if let Ok(value) = proto.to_str() {
                            let first = value.split(',').next().unwrap_or("").trim();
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
                let tx = Arc::new(tokio::sync::Mutex::new(tx));
                while let Some(Ok(Message::Text(txt))) = rx.next().await {
                    for frame in parse_ndjson_frames(&txt).unwrap() {
                        if let IncomingFrame::ServerRequest(req) = frame {
                            let params = req.params.clone().unwrap_or(Value::Null);
                            recorded
                                .lock()
                                .unwrap()
                                .push((req.method.clone(), params.clone()));
                            let tx = Arc::clone(&tx);
                            let handler = Arc::clone(&handler);
                            tokio::spawn(async move {
                                let resp = match handler(req.method, params).await {
                                    Ok(val) => RpcResponse::ok(req.id, val),
                                    Err((code, msg)) => RpcResponse::err(req.id, code, msg, None),
                                };
                                let line = resp.to_ndjson_line().unwrap();
                                let _ = tx.lock().await.send(Message::Text(line.into())).await;
                            });
                        }
                    }
                }
            });
        }
    });

    (format!("http://{addr}"), log)
}

#[tokio::test]
async fn create_direct_chat_top_level_and_nested_info_stored_id_resolve_selection_to_surviving_chat(
) {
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

    let phase = Arc::new(Mutex::new(0u8));
    let phase_ref = Arc::clone(&phase);
    let (url, _) = spawn_async_mock_gateway(move |method, params| {
        let current_phase = *phase_ref.lock().unwrap();
        async move {
            match method.as_str() {
                "session.create" => match current_phase {
                    0 => Ok(json!({
                        "session_id": "rt-top-1",
                        "stored_session_id": "stored-top-1",
                        "info": {
                            "stored_session_id": "ignored-fallback",
                            "model": "gpt-5"
                        }
                    })),
                    1 => Ok(json!({
                        "session_id": "rt-nested-2",
                        "stored_session_id": null,
                        "info": {
                            "stored_session_id": "stored-nested-2",
                            "model": "claude-sonnet-4-5",
                            "provider": "anthropic"
                        }
                    })),
                    _ => Ok(json!({
                        "session_id": "rt-staged-3",
                        "stored_session_id": null,
                        "info": { "stored_session_id": "" }
                    })),
                },
                "profiles.list" => Ok(json!({"profiles": [{"name": "default", "active": true}]})),
                "model.options" => Ok(json!({"providers": []})),
                "subagent.list" => Ok(json!([])),
                "session.list" => match (current_phase, params["scope"].as_str()) {
                    (0, Some("stored")) => Ok(json!({
                        "sessions": [{"id": "stored-top-1", "title": null, "started_at": null}]
                    })),
                    (0, Some("live")) => Ok(json!([
                        {"session_id": "rt-top-1", "resolved_id": "stored-top-1", "running": false}
                    ])),
                    (1, Some("stored")) => Ok(json!({"sessions": []})),
                    (1, Some("live")) => Ok(json!([
                        {"session_id": "rt-nested-2", "running": false}
                    ])),
                    (_, Some("stored")) => Ok(json!({"sessions": []})),
                    (_, Some("live")) => Ok(json!([
                        {
                            "session_id": "rt-staged-3",
                            "resolved_id": "stored-promoted-3",
                            "running": false
                        }
                    ])),
                    other => panic!("unexpected session.list: {other:?}"),
                },
                _ => Err((-32601, "unused".to_string())),
            }
        }
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;

    // 1. Top-level `stored_session_id` resolves selection to a surviving canonical chat.
    engine
        .dispatch(CoreCommand::CreateDirectChat {
            gateway_id: "gw".into(),
            profile: Some("default".into()),
            title: None,
            model: None,
            reasoning_effort: None,
            intent_id: Some("create-top".into()),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        let selected = st.open_conversation_id.as_deref().unwrap();
        assert_eq!(selected, "dm:inst-1:stored-top-1");
        let chat = st
            .direct_chats
            .get(selected)
            .expect("selected conversation must survive sync");
        assert_eq!(chat.session_id, "stored-top-1");
        assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-top-1"));
        assert!(!st.direct_chats.contains_key("dm:inst-1:rt-top-1"));
        assert_eq!(
            st.resolve_direct_id("dm:inst-1:rt-top-1"),
            "dm:inst-1:stored-top-1"
        );
    }

    // 2. Nested `info.stored_session_id` fallback resolves selection to a surviving canonical chat
    //    even when pre-first-prompt `session.list` only echoes the live runtime id.
    *phase.lock().unwrap() = 1;
    engine
        .dispatch(CoreCommand::CreateDirectChat {
            gateway_id: "gw".into(),
            profile: Some("default".into()),
            title: None,
            model: None,
            reasoning_effort: None,
            intent_id: Some("create-nested".into()),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        let selected = st.open_conversation_id.as_deref().unwrap();
        assert_eq!(selected, "dm:inst-1:stored-nested-2");
        let chat = st
            .direct_chats
            .get(selected)
            .expect("nested info.stored_session_id chat must survive sync");
        assert_eq!(chat.session_id, "stored-nested-2");
        assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-nested-2"));
        assert_eq!(chat.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(chat.provider.as_deref(), Some("anthropic"));
        assert!(!st.direct_chats.contains_key("dm:inst-1:rt-nested-2"));
        assert_eq!(
            st.resolve_direct_id("dm:inst-1:rt-nested-2"),
            "dm:inst-1:stored-nested-2"
        );
    }

    // 3. Staged runtime id promoted during sync keeps selection on the promoted surviving chat.
    *phase.lock().unwrap() = 2;
    engine
        .dispatch(CoreCommand::CreateDirectChat {
            gateway_id: "gw".into(),
            profile: Some("default".into()),
            title: None,
            model: None,
            reasoning_effort: None,
            intent_id: Some("create-staged".into()),
        })
        .await
        .unwrap();
    {
        let st = engine.state.read().await;
        let selected = st.open_conversation_id.as_deref().unwrap();
        assert_eq!(selected, "dm:inst-1:stored-promoted-3");
        let chat = st
            .direct_chats
            .get(selected)
            .expect("promoted conversation must survive sync");
        assert_eq!(chat.session_id, "stored-promoted-3");
        assert_eq!(chat.runtime_session_id.as_deref(), Some("rt-staged-3"));
        assert!(!st.direct_chats.contains_key("dm:inst-1:rt-staged-3"));
        assert_eq!(
            st.resolve_direct_id("dm:inst-1:rt-staged-3"),
            "dm:inst-1:stored-promoted-3"
        );
    }
}

#[tokio::test]
async fn create_direct_chat_does_not_overwrite_user_selection_switched_during_sync() {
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

    let sync_entered = Arc::new(tokio::sync::Notify::new());
    let release_sync = Arc::new(tokio::sync::Notify::new());
    let pause_live_list = Arc::new(std::sync::atomic::AtomicBool::new(true));

    let entered_gw = Arc::clone(&sync_entered);
    let release_gw = Arc::clone(&release_sync);
    let pause_gw = Arc::clone(&pause_live_list);

    let (url, _) = spawn_async_mock_gateway(move |method, params| {
        let entered = Arc::clone(&entered_gw);
        let release = Arc::clone(&release_gw);
        let pause = Arc::clone(&pause_gw);
        async move {
            match method.as_str() {
                "session.create" => Ok(json!({
                    "session_id": "rt-race",
                    "stored_session_id": null,
                    "info": { "stored_session_id": "" }
                })),
                "profiles.list" => Ok(json!({"profiles": [{"name": "default", "active": true}]})),
                "model.options" => Ok(json!({"providers": []})),
                "subagent.list" => Ok(json!([])),
                "session.resume" => Ok(json!({
                    "session_id": "rt-user-selected",
                    "message_count": 1,
                    "messages": [{"role": "user", "text": "hello", "row_id": 1}]
                })),
                "session.list" => match params["scope"].as_str() {
                    Some("stored") => Ok(json!({
                        "sessions": [{"id": "user-selected", "title": "Existing Thread"}]
                    })),
                    Some("live") => {
                        if pause.swap(false, std::sync::atomic::Ordering::SeqCst) {
                            entered.notify_one();
                            release.notified().await;
                        }
                        Ok(json!([
                            {
                                "session_id": "rt-race",
                                "resolved_id": "stored-race",
                                "running": false
                            }
                        ]))
                    }
                    other => panic!("unexpected scope: {other:?}"),
                },
                _ => Err((-32601, "unused".to_string())),
            }
        }
    })
    .await;
    attach_mock_gateway(&engine, "gw", &url).await;
    let user_conv = seed_direct_chat(&engine, "gw", "user-selected", Some("rt-user"), None).await;
    let _initial = seed_direct_chat(&engine, "gw", "initial-open", Some("rt-init"), None).await;

    let engine_create = Arc::clone(&engine);
    let create_fut = async move {
        engine_create
            .dispatch(CoreCommand::CreateDirectChat {
                gateway_id: "gw".into(),
                profile: Some("default".into()),
                title: Some("Background New Chat".into()),
                model: None,
                reasoning_effort: None,
                intent_id: Some("intent-create-race".into()),
            })
            .await
            .unwrap();
    };

    let engine_switch = Arc::clone(&engine);
    let user_conv_switch = user_conv.clone();
    let switch_fut = async move {
        sync_entered.notified().await;
        // Before switching, `session.create` focused the staged new chat and began `sync_one_gateway`.
        assert_eq!(
            engine_switch
                .state
                .read()
                .await
                .open_conversation_id
                .as_deref(),
            Some("dm:inst-1:rt-race")
        );
        engine_switch
            .dispatch(CoreCommand::OpenConversation {
                conversation_id: user_conv_switch.clone(),
            })
            .await
            .unwrap();
        assert_eq!(
            engine_switch
                .state
                .read()
                .await
                .open_conversation_id
                .as_deref(),
            Some(user_conv_switch.as_str())
        );
        release_sync.notify_one();
    };

    tokio::join!(create_fut, switch_fut);

    let st = engine.state.read().await;
    assert_eq!(
        st.open_conversation_id.as_deref(),
        Some(user_conv.as_str()),
        "completing create+sync must never overwrite a concurrent user selection"
    );
    assert!(st.direct_chats.contains_key(&user_conv));
    let promoted = st
        .direct_chats
        .get("dm:inst-1:stored-race")
        .expect("new chat must still promote to its durable key");
    assert_eq!(promoted.session_id, "stored-race");
    assert_eq!(promoted.runtime_session_id.as_deref(), Some("rt-race"));
    assert_eq!(promoted.title, "Background New Chat");
    assert!(!st.direct_chats.contains_key("dm:inst-1:rt-race"));
    assert_eq!(
        st.resolve_direct_id("dm:inst-1:rt-race"),
        "dm:inst-1:stored-race"
    );
}
