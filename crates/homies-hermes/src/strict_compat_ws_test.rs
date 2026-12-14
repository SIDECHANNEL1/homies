//! Strict local WebSocket tests against standalone `METHODS` and canonical `CANONICAL_METHODS`
//! validators, echoing negotiated `hermes-gateway-v1` subprotocol and asserting exact outbound
//! JSON and RPC operation counts.

use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use crate::client::GatewayClient;
use crate::error::HermesError;
use crate::groups_rpc::{parse_groups_list_result, parse_groups_log_result};
use crate::prompt_rpc::{PromptAttachment, PromptSubmitRequest};
use crate::protocol::{parse_ndjson_frames, IncomingFrame, RpcResponse, GATEWAY_SUBPROTOCOL};
use crate::registry::AgentEndpoint;

type RecordedCalls = Arc<Mutex<Vec<(String, Value)>>>;

#[derive(Clone, Copy)]
enum PeerValidator {
    Standalone,
    Canonical,
}

async fn spawn_strict_peer(
    ready_authority: bool,
    validator: PeerValidator,
    injected_error: Option<(&'static str, i64, &'static str, Option<Value>)>,
) -> (AgentEndpoint, RecordedCalls) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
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
                    "client must request {GATEWAY_SUBPROTOCOL}, got '{proto}'"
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

                        let resp = match injected_error {
                            Some((target_method, code, msg, ref data))
                                if req.method == target_method =>
                            {
                                RpcResponse::err(req.id, code, msg, data.clone())
                            }
                            _ => validate_and_handle(validator, req.id, &req.method, &params),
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

    (
        AgentEndpoint::new("strict-gw", "Strict GW", format!("http://{addr}")),
        log,
    )
}

fn validate_and_handle(
    validator: PeerValidator,
    id: crate::protocol::RpcId,
    method: &str,
    params: &Value,
) -> RpcResponse {
    match validator {
        PeerValidator::Standalone => handle_standalone(id, method, params),
        PeerValidator::Canonical => handle_canonical(id, method, params),
    }
}

fn standalone_extra_err(
    id: crate::protocol::RpcId,
    method: &str,
    extras: &[String],
) -> RpcResponse {
    let body = extras
        .iter()
        .map(|k| format!("{k}: Extra inputs are not permitted"))
        .collect::<Vec<_>>()
        .join("; ");
    let msg = format!(
        "invalid params for {method}: {body} — the client and server are on different versions"
    );
    RpcResponse::err(id, 4000, msg, None)
}

fn extra_keys(params: &Value, allowed: &[&str]) -> Vec<String> {
    let Some(obj) = params.as_object() else {
        return Vec::new();
    };
    let mut out: Vec<String> = obj
        .keys()
        .filter(|k| !allowed.contains(&k.as_str()))
        .cloned()
        .collect();
    out.sort();
    out
}

fn handle_standalone(id: crate::protocol::RpcId, method: &str, params: &Value) -> RpcResponse {
    match method {
        "session.create" => {
            let extras = extra_keys(
                params,
                &[
                    "idempotency_key",
                    "title",
                    "profile",
                    "model",
                    "source",
                    "reasoning_effort",
                ],
            );
            if !extras.is_empty() {
                return standalone_extra_err(id, method, &extras);
            }
            if params.get("source").and_then(Value::as_str) != Some("gui") {
                return RpcResponse::err(
                    id,
                    4000,
                    "invalid params for session.create: source: Input should be 'gui', 'tui' or 'cli'",
                    None,
                );
            }
            RpcResponse::ok(
                id,
                json!({"session_id": "rt-sa-1", "session_key": "dur-sa-1"}),
            )
        }
        "session.list" => {
            let extras = extra_keys(params, &["limit", "include_hidden", "profile"]);
            if !extras.is_empty() {
                return standalone_extra_err(id, method, &extras);
            }
            RpcResponse::ok(
                id,
                json!({
                    "sessions": [
                        {"session_id": "dur-sa-1", "title": "Standalone Chat", "message_count": 3}
                    ]
                }),
            )
        }
        "session.active_list" => {
            let extras = extra_keys(params, &["profile"]);
            if !extras.is_empty() {
                return standalone_extra_err(id, method, &extras);
            }
            RpcResponse::ok(
                id,
                json!({
                    "sessions": [
                        {"id": "rt-w", "session_key": "dur-w", "status": "working", "title": "W"},
                        {"id": "rt-s", "session_key": "dur-s", "status": "streaming"},
                        {"id": "rt-wait", "session_key": "dur-wait", "status": "waiting"},
                        {"id": "rt-start", "session_key": "dur-start", "status": "starting"},
                        {"id": "rt-res", "session_key": "dur-res", "status": "resuming"},
                        {"id": "rt-idle", "session_key": "dur-idle", "status": "idle"}
                    ]
                }),
            )
        }
        "session.resume" => {
            let extras = extra_keys(params, &["session_id", "profile"]);
            if !extras.is_empty() {
                return standalone_extra_err(id, method, &extras);
            }
            RpcResponse::ok(id, json!({"session_id": "rt-sa-1", "messages": []}))
        }
        "prompt.submit" => {
            let extras = extra_keys(params, &["session_id", "text", "profile", "queued"]);
            if !extras.is_empty() {
                return standalone_extra_err(id, method, &extras);
            }
            RpcResponse::ok(id, json!({"status": "streaming", "user_row_id": 11}))
        }
        "session.interrupt" => {
            let extras = extra_keys(params, &["session_id", "profile"]);
            if !extras.is_empty() {
                return standalone_extra_err(id, method, &extras);
            }
            RpcResponse::ok(id, json!({"ok": true}))
        }
        "config.set" => RpcResponse::ok(id, json!({"ok": true})),
        _ => RpcResponse::err(id, -32601, format!("unknown method: {method}"), None),
    }
}

fn canonical_invalid_params(id: crate::protocol::RpcId, fields: Vec<String>) -> RpcResponse {
    RpcResponse::err(
        id,
        4001,
        "invalid_params",
        Some(json!({"reason": "invalid_params", "fields": fields})),
    )
}

fn handle_canonical(id: crate::protocol::RpcId, method: &str, params: &Value) -> RpcResponse {
    match method {
        "runtime.describe" => RpcResponse::ok(
            id,
            json!({
                "instance_id": "inst-canon-1",
                "profile_id": "default",
                "authority_epoch": 5,
                "capabilities": ["session_authority_v1", "display_v1"],
                "session_create": {
                    "sources": ["gui", "tui"],
                    "parameters": ["request_id", "title", "model", "reasoning"]
                }
            }),
        ),
        "session.create" => {
            let mut bad = extra_keys(
                params,
                &[
                    "request_id",
                    "title",
                    "profile",
                    "model",
                    "source",
                    "reasoning",
                ],
            );
            if params.get("source").and_then(Value::as_str) != Some("gui") {
                bad.push("source".into());
            }
            if !bad.is_empty() {
                return canonical_invalid_params(id, bad);
            }
            RpcResponse::ok(
                id,
                json!({"session_id": "rt-c-1", "stored_session_id": "dur-c-1"}),
            )
        }
        "session.list" => {
            let mut bad = extra_keys(params, &["scope", "limit", "include_hidden", "profile"]);
            let valid_scope = matches!(
                params.get("scope").and_then(Value::as_str),
                Some("live" | "stored")
            );
            if !valid_scope {
                bad.push("scope".into());
            }
            let valid_limit = params
                .get("limit")
                .and_then(Value::as_i64)
                .is_some_and(|l| (1..=200).contains(&l));
            if !valid_limit {
                bad.push("limit".into());
            }
            if !bad.is_empty() {
                return canonical_invalid_params(id, bad);
            }
            RpcResponse::ok(
                id,
                json!({
                    "sessions": [
                        {"session_id": "dur-c-1", "title": "Canonical Chat", "running": false}
                    ]
                }),
            )
        }
        "session.resume" => {
            let bad = extra_keys(params, &["session_id", "profile"]);
            if !bad.is_empty() {
                return canonical_invalid_params(id, bad);
            }
            RpcResponse::ok(
                id,
                json!({"session_id": "rt-c-1", "execution_generation": 3, "messages": []}),
            )
        }
        "prompt.submit" => {
            let mut bad = extra_keys(
                params,
                &[
                    "session_id",
                    "text",
                    "profile",
                    "surface",
                    "submission_id",
                    "input_id",
                    "attachments",
                    "queued",
                    "model_override",
                ],
            );
            for req_key in ["surface", "submission_id", "input_id"] {
                if params.get(req_key).and_then(Value::as_str).is_none() {
                    bad.push(req_key.into());
                }
            }
            if params.get("model_override").is_some_and(|mo| {
                !mo.is_object() || mo.get("model").and_then(Value::as_str).is_none()
            }) {
                bad.push("model_override".into());
            }
            if !bad.is_empty() {
                return canonical_invalid_params(id, bad);
            }
            RpcResponse::ok(
                id,
                json!({
                    "admission_id": "adm-c-1",
                    "ref": {"session_id": "dur-c-1"},
                    "status": "running",
                    "execution_generation": 4
                }),
            )
        }
        "session.interrupt" => {
            let mut bad = extra_keys(params, &["session_id", "execution_generation", "profile"]);
            if params
                .get("execution_generation")
                .and_then(Value::as_i64)
                .is_none()
            {
                bad.push("execution_generation".into());
            }
            if !bad.is_empty() {
                return canonical_invalid_params(id, bad);
            }
            RpcResponse::ok(id, json!({"ok": true}))
        }
        "config.set" => RpcResponse::ok(id, json!({"ok": true})),
        _ => RpcResponse::err(id, -32601, format!("unknown method: {method}"), None),
    }
}

#[tokio::test]
async fn strict_standalone_peer_first_request_matches_exact_wire_json() {
    let (ep, log) = spawn_strict_peer(false, PeerValidator::Standalone, None).await;
    let client = GatewayClient::new().unwrap();
    let conn = client.connect_with_ticket(&ep, "tkt-sa").await.unwrap();

    let created = conn
        .session_create(
            Some("key-sa-1"),
            Some("Release Notes"),
            Some("work"),
            Some("gpt-5"),
            Some("high"),
        )
        .await
        .unwrap();
    assert_eq!(created["session_id"], "rt-sa-1");

    let stored = conn
        .sessions_list("stored", 600, true, Some("work"))
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].session_id, "dur-sa-1");

    let live = conn
        .sessions_list("live", 200, true, Some("work"))
        .await
        .unwrap();
    assert_eq!(live.len(), 6);
    assert_eq!(live[0].effective_id(), "rt-w");
    assert_eq!(live[0].resolved_id.as_deref(), Some("dur-w"));
    assert!(live[0].running);
    assert!(live[1].running && live[2].running && live[3].running && live[4].running);
    assert!(!live[5].running, "idle status must not report running");

    let sub = conn
        .prompt_submit(&PromptSubmitRequest {
            session_id: "rt-sa-1",
            text: "deploy",
            submission_id: Some("sub-ignored-on-sa"),
            profile: Some("work"),
            attachments: &[],
            queued: true,
            model_override: None,
        })
        .await
        .unwrap();
    assert_eq!(sub["user_row_id"], 11);

    // Unsupported model_override and attachments fail explicitly before sending any RPC.
    assert!(matches!(
        conn.prompt_submit(&PromptSubmitRequest {
            session_id: "rt-sa-1",
            text: "override",
            submission_id: Some("sub-2"),
            profile: Some("work"),
            attachments: &[],
            queued: false,
            model_override: Some("gpt-5"),
        })
        .await,
        Err(HermesError::Protocol(_))
    ));
    let files = [PromptAttachment {
        path: "/tmp/a.png".into(),
        mime: "image/png".into(),
    }];
    assert!(matches!(
        conn.prompt_submit(&PromptSubmitRequest {
            session_id: "rt-sa-1",
            text: "attach",
            submission_id: Some("sub-3"),
            profile: Some("work"),
            attachments: &files,
            queued: false,
            model_override: None,
        })
        .await,
        Err(HermesError::Protocol(_))
    ));

    let stopped = conn
        .session_interrupt("rt-sa-1", 8, Some("work"))
        .await
        .unwrap();
    assert_eq!(stopped["ok"], true);
    conn.close().await.unwrap();

    let calls = log.lock().unwrap().clone();
    assert_eq!(calls.len(), 5, "every call must succeed on first request");
    assert_eq!(
        calls[0],
        (
            "session.create".into(),
            json!({
                "source": "gui",
                "idempotency_key": "key-sa-1",
                "title": "Release Notes",
                "profile": "work",
                "model": "gpt-5",
                "reasoning_effort": "high",
            })
        )
    );
    assert_eq!(
        calls[1],
        (
            "session.list".into(),
            json!({"limit": 600, "include_hidden": true, "profile": "work"})
        )
    );
    assert_eq!(
        calls[2],
        ("session.active_list".into(), json!({"profile": "work"}))
    );
    assert_eq!(
        calls[3],
        (
            "prompt.submit".into(),
            json!({"session_id": "rt-sa-1", "text": "deploy", "profile": "work", "queued": true})
        )
    );
    assert_eq!(
        calls[4],
        (
            "session.interrupt".into(),
            json!({"session_id": "rt-sa-1", "profile": "work"})
        )
    );
}

#[tokio::test]
async fn strict_canonical_peer_keeps_profile_title_model_and_clamps_list_limit() {
    let (ep, log) = spawn_strict_peer(true, PeerValidator::Canonical, None).await;
    let client = GatewayClient::new().unwrap();
    let conn = client.connect_with_ticket(&ep, "tkt-canon").await.unwrap();

    let desc = conn.runtime_describe().await.unwrap();
    assert_eq!(desc.instance(), Some("inst-canon-1"));

    let created = conn
        .session_create(
            Some("key-c-1"),
            Some("Architecture"),
            Some("work"),
            Some("claude-sonnet"),
            Some("high"),
        )
        .await
        .unwrap();
    assert_eq!(created["stored_session_id"], "dur-c-1");

    let _ = conn
        .sessions_list("stored", 1_000, false, Some("work"))
        .await
        .unwrap();
    let _ = conn
        .sessions_list("live", 200, true, Some("work"))
        .await
        .unwrap();

    let _ = conn
        .prompt_submit(&PromptSubmitRequest {
            session_id: "rt-c-1",
            text: "review",
            submission_id: Some("sub-c-1"),
            profile: Some("work"),
            attachments: &[],
            queued: true,
            model_override: Some("gpt-5"),
        })
        .await
        .unwrap();

    let _ = conn
        .session_interrupt("rt-c-1", 4, Some("work"))
        .await
        .unwrap();
    conn.close().await.unwrap();

    let calls = log.lock().unwrap().clone();
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[0].0, "runtime.describe");
    assert_eq!(
        calls[1],
        (
            "session.create".into(),
            json!({
                "source": "gui",
                "request_id": "key-c-1",
                "title": "Architecture",
                "profile": "work",
                "model": "claude-sonnet",
                "reasoning": "high",
            })
        )
    );
    assert_eq!(
        calls[2],
        (
            "session.list".into(),
            json!({"scope": "stored", "limit": 200, "include_hidden": false, "profile": "work"})
        )
    );
    assert_eq!(
        calls[3],
        (
            "session.list".into(),
            json!({"scope": "live", "limit": 200, "include_hidden": true, "profile": "work"})
        )
    );
    assert_eq!(
        calls[4],
        (
            "prompt.submit".into(),
            json!({
                "session_id": "rt-c-1",
                "text": "review",
                "profile": "work",
                "surface": "desktop",
                "submission_id": "sub-c-1",
                "input_id": "sub-c-1",
                "queued": true,
                "model_override": {"model": "gpt-5"},
            })
        )
    );
    assert_eq!(
        calls[5],
        (
            "session.interrupt".into(),
            json!({"session_id": "rt-c-1", "execution_generation": 4, "profile": "work"})
        )
    );
}

#[tokio::test]
async fn misleading_ready_flag_on_standalone_adapts_once_and_caches_per_connection() {
    // Connection 1: `session.create` learns standalone, then list/submit/stop succeed on try 1.
    let (ep, log) = spawn_strict_peer(true, PeerValidator::Standalone, None).await;
    let client = GatewayClient::new().unwrap();
    let conn = client.connect_with_ticket(&ep, "tkt-mis-1").await.unwrap();
    assert!(conn.is_session_authority());

    let created = conn
        .session_create(
            Some("stable-key-9"),
            Some("Misleading"),
            Some("work"),
            Some("gpt-5"),
            Some("medium"),
        )
        .await
        .unwrap();
    assert_eq!(created["session_id"], "rt-sa-1");
    assert!(
        !conn.is_session_authority(),
        "connection must learn standalone"
    );

    let _ = conn
        .sessions_list("stored", 500, false, Some("work"))
        .await
        .unwrap();
    let _ = conn
        .sessions_list("live", 200, false, Some("work"))
        .await
        .unwrap();
    let _ = conn
        .prompt_submit(&PromptSubmitRequest {
            session_id: "rt-sa-1",
            text: "hi",
            submission_id: Some("sub-m1"),
            profile: Some("work"),
            attachments: &[],
            queued: false,
            model_override: None,
        })
        .await
        .unwrap();
    let _ = conn
        .session_interrupt("rt-sa-1", 3, Some("work"))
        .await
        .unwrap();
    conn.close().await.unwrap();

    let calls = log.lock().unwrap().clone();
    assert_eq!(
        calls.len(),
        6,
        "2 for initial create adaptation + 1 each for 4 subsequent RPCs"
    );
    assert_eq!(calls[0].0, "session.create");
    assert_eq!(calls[0].1["request_id"], "stable-key-9");
    assert!(calls[0].1.get("idempotency_key").is_none());
    assert_eq!(
        calls[1],
        (
            "session.create".into(),
            json!({
                "source": "gui",
                "idempotency_key": "stable-key-9",
                "title": "Misleading",
                "profile": "work",
                "model": "gpt-5",
                "reasoning_effort": "medium",
            })
        )
    );
    assert_eq!(calls[2].0, "session.list");
    assert!(calls[2].1.get("scope").is_none());
    assert_eq!(calls[2].1["limit"], 500);
    assert_eq!(calls[3].0, "session.active_list");
    assert_eq!(calls[4].0, "prompt.submit");
    assert!(calls[4].1.get("surface").is_none());
    assert_eq!(calls[5].0, "session.interrupt");
    assert!(calls[5].1.get("execution_generation").is_none());

    // Connection 2 (fresh route to a real canonical peer): schema learning must not leak across connections.
    let (ep_canon, log_canon) = spawn_strict_peer(true, PeerValidator::Canonical, None).await;
    let conn_canon = client
        .connect_with_ticket(&ep_canon, "tkt-canon-2")
        .await
        .unwrap();
    assert!(conn_canon.is_session_authority());
    let _ = conn_canon
        .session_interrupt("rt-c-1", 12, Some("work"))
        .await
        .unwrap();
    conn_canon.close().await.unwrap();
    let canon_calls = log_canon.lock().unwrap().clone();
    assert_eq!(canon_calls.len(), 1);
    assert_eq!(canon_calls[0].1["execution_generation"], 12);

    // Connection 3: misleading-ready standalone hit directly by `prompt.submit` with `model_override`
    // refuses degraded retry and returns explicit unsupported error after 1 attempt.
    let (ep_sub, log_sub) = spawn_strict_peer(true, PeerValidator::Standalone, None).await;
    let conn_sub = client
        .connect_with_ticket(&ep_sub, "tkt-mis-sub")
        .await
        .unwrap();
    let err = conn_sub
        .prompt_submit(&PromptSubmitRequest {
            session_id: "rt-sa-1",
            text: "must use override",
            submission_id: Some("sub-over"),
            profile: Some("work"),
            attachments: &[],
            queued: false,
            model_override: Some("gpt-5"),
        })
        .await
        .unwrap_err();
    assert!(matches!(err, HermesError::Protocol(_)));
    assert_eq!(log_sub.lock().unwrap().len(), 1);
    conn_sub.close().await.unwrap();

    // Connection 4: misleading-ready standalone hit directly by `prompt.submit` (representable) and `session.interrupt`.
    let (ep_direct, log_direct) = spawn_strict_peer(true, PeerValidator::Standalone, None).await;
    let conn_direct = client
        .connect_with_ticket(&ep_direct, "tkt-mis-direct")
        .await
        .unwrap();
    let _ = conn_direct
        .prompt_submit(&PromptSubmitRequest {
            session_id: "rt-sa-1",
            text: "hello",
            submission_id: Some("sub-d"),
            profile: Some("work"),
            attachments: &[],
            queued: true,
            model_override: None,
        })
        .await
        .unwrap();
    conn_direct.close().await.unwrap();
    assert_eq!(log_direct.lock().unwrap().len(), 2);

    let (ep_stop, log_stop) = spawn_strict_peer(true, PeerValidator::Standalone, None).await;
    let conn_stop = client
        .connect_with_ticket(&ep_stop, "tkt-mis-stop")
        .await
        .unwrap();
    let _ = conn_stop
        .session_interrupt("rt-sa-1", 5, Some("work"))
        .await
        .unwrap();
    conn_stop.close().await.unwrap();
    assert_eq!(log_stop.lock().unwrap().len(), 2);

    // Connection 5: canonical peer with misleading `session_authority: false` adapts via 4001 invalid_params.
    let (ep_rev, log_rev) = spawn_strict_peer(false, PeerValidator::Canonical, None).await;
    let conn_rev = client
        .connect_with_ticket(&ep_rev, "tkt-mis-rev")
        .await
        .unwrap();
    let created_rev = conn_rev
        .session_create(
            Some("rev-key"),
            Some("Canon"),
            Some("work"),
            Some("gpt-5"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(created_rev["stored_session_id"], "dur-c-1");
    assert!(conn_rev.is_session_authority());
    conn_rev.close().await.unwrap();
    let rev_calls = log_rev.lock().unwrap().clone();
    assert_eq!(rev_calls.len(), 2);
    assert_eq!(rev_calls[0].1["idempotency_key"], "rev-key");
    assert_eq!(rev_calls[1].1["request_id"], "rev-key");
}

#[tokio::test]
async fn non_validation_errors_and_post_create_config_failures_never_retry_mutations() {
    let client = GatewayClient::new().unwrap();

    for (method, code, msg, data) in [
        ("session.create", 4000, "session quota exceeded", None),
        (
            "session.create",
            4000,
            "invalid params for session.create: meta.request_id: Extra inputs are not permitted",
            None,
        ),
        (
            "session.create",
            4000,
            "invalid params for session.create: request_id: Input should be a valid string",
            None,
        ),
        (
            "session.create",
            4000,
            "invalid params for session.create: request_id: Missing required argument",
            None,
        ),
        (
            "session.create",
            4000,
            "note: invalid params for session.create: request_id: Extra inputs are not permitted",
            None,
        ),
        (
            "session.create",
            4000,
            "invalid params for session.create: reasoning: Extra inputs are not permitted",
            None,
        ),
        ("session.create", 4001, "invalid_params", None),
        (
            "session.create",
            4001,
            "invalid params: idempotency_key",
            Some(json!({"reason": "invalid_params", "fields": ["idempotency_key"]})),
        ),
        (
            "session.create",
            4001,
            "invalid_params",
            Some(json!({"reason": "invalid_params", "fields": ["meta.request_id"]})),
        ),
        (
            "session.create",
            4001,
            "invalid_params",
            Some(json!({"reason": "invalid_params", "fields": [{"loc": ["request_id"]}]})),
        ),
        (
            "session.create",
            4001,
            "stale_generation",
            Some(json!({"reason": "stale_generation"})),
        ),
        ("session.create", 4003, "permission_denied", None),
        ("prompt.submit", 4000, "session not found", None),
        (
            "prompt.submit",
            4000,
            "invalid params for prompt.submit: model_override.model: Extra inputs are not permitted",
            None,
        ),
        ("prompt.submit", 4003, "permission_denied", None),
        (
            "session.interrupt",
            4001,
            "stale_generation",
            Some(json!({"reason": "stale_generation", "fields": ["execution_generation"]})),
        ),
        ("session.interrupt", 4000, "not running", None),
    ] {
        let (ep, log) = spawn_strict_peer(
            true,
            PeerValidator::Canonical,
            Some((method, code, msg, data)),
        )
        .await;
        let conn = client.connect_with_ticket(&ep, "tkt-err").await.unwrap();
        let err = match method {
            "session.create" => conn
                .session_create(Some("k1"), Some("T"), Some("work"), None, None)
                .await
                .unwrap_err(),
            "prompt.submit" => conn
                .prompt_submit(&PromptSubmitRequest {
                    session_id: "rt-c-1",
                    text: "hi",
                    submission_id: Some("sub-1"),
                    profile: Some("work"),
                    attachments: &[],
                    queued: false,
                    model_override: None,
                })
                .await
                .unwrap_err(),
            "session.interrupt" => conn
                .session_interrupt("rt-c-1", 1, Some("work"))
                .await
                .unwrap_err(),
            _ => unreachable!(),
        };
        assert_eq!(
            err,
            HermesError::RpcError {
                code,
                message: msg.to_string(),
            }
        );
        assert_eq!(
            log.lock().unwrap().len(),
            1,
            "{method} ({code} {msg}) must not retry"
        );
        conn.close().await.unwrap();
    }

    // Post-create `config.set` failure must never fail or replay `session.create`.
    let (ep_cfg, log_cfg) = spawn_strict_peer(
        true,
        PeerValidator::Canonical,
        Some(("config.set", 4000, "invalid reasoning level", None)),
    )
    .await;
    let conn_cfg = client
        .connect_with_ticket(&ep_cfg, "tkt-post-cfg")
        .await
        .unwrap();
    let res = conn_cfg
        .session_create(
            Some("k-cfg"),
            Some("Title"),
            Some("work"),
            Some("gpt-5"),
            Some("extreme"),
        )
        .await
        .unwrap();
    assert_eq!(res["session_id"], "rt-c-1");
    conn_cfg.close().await.unwrap();
    let cfg_calls = log_cfg.lock().unwrap().clone();
    assert_eq!(cfg_calls.len(), 2);
    assert_eq!(cfg_calls[0].0, "session.create");
    assert_eq!(cfg_calls[1].0, "config.set");
}

#[test]
fn groups_list_result_enforces_rooms_contract_and_handles_optional_next_offset() {
    let room = |n: usize| json!({"room_id": format!("r-{n}"), "name": format!("Room {n}")});
    let two: Vec<Value> = (0..2).map(room).collect();

    let explicit_next =
        parse_groups_list_result(json!({"rooms": two, "next_offset": 2}), Some(2), Some(0))
            .unwrap();
    assert_eq!(explicit_next.next_offset, Some(2));

    let explicit_null =
        parse_groups_list_result(json!({"rooms": two, "next_offset": null}), Some(2), Some(0))
            .unwrap();
    assert_eq!(explicit_null.next_offset, None);

    // Absent optional `next_offset` on a saturated `limit`-sized page advances instead of hiding partial list.
    let absent_on_full = parse_groups_list_result(json!({"rooms": two}), Some(2), Some(4)).unwrap();
    assert_eq!(absent_on_full.next_offset, Some(6));

    // Absent optional `next_offset` on an unsaturated page terminates cleanly.
    let absent_on_short =
        parse_groups_list_result(json!({"rooms": two}), Some(5), Some(4)).unwrap();
    assert_eq!(absent_on_short.next_offset, None);

    // Malformed success missing `rooms` or using unsupported synthetic shapes must error.
    assert!(parse_groups_list_result(json!({}), Some(2), Some(0)).is_err());
    assert!(parse_groups_list_result(json!({"ok": true}), Some(2), Some(0)).is_err());
    assert!(parse_groups_list_result(json!({"items": two}), Some(2), Some(0)).is_err());
    assert!(parse_groups_list_result(json!(two), Some(2), Some(0)).is_err());
    assert!(parse_groups_list_result(json!({"rooms": null}), Some(2), Some(0)).is_err());
}

#[test]
fn groups_log_result_requires_events_array() {
    // An empty object must not deserialize into an empty terminal page: callers scan
    // the log to prove an event absent, so a malformed reply has to be an error.
    assert!(parse_groups_log_result(json!({})).is_err());
    assert!(parse_groups_log_result(json!({"ok": true})).is_err());
    assert!(parse_groups_log_result(json!({"events": null})).is_err());
    assert!(parse_groups_log_result(json!({"events": "none"})).is_err());

    let empty =
        parse_groups_log_result(json!({"events": [], "cursor": 0, "has_more": false})).unwrap();
    assert!(empty.events.is_empty());
    assert!(!empty.has_more);

    let page = parse_groups_log_result(json!({
        "events": [{"room_id": "r-1", "seq": 7, "event_id": "e-1", "kind": "message.user"}],
        "cursor": 7,
        "has_more": true
    }))
    .unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].event_id, "e-1");
    assert_eq!(page.cursor, 7);
    assert!(page.has_more);
}
