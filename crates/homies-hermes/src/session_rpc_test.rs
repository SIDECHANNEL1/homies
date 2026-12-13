//! Unit and loopback WS tests for `session.create`, `session.interrupt`, and `session.transcript`.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_hdr_async, WebSocketStream};

use super::*;
use crate::auth::{GatewayCredentials, GatewayHttpClient, WsAuth};
use crate::client::GatewayClient;
use crate::protocol::{IncomingFrame, RpcResponse};
use crate::registry::AgentEndpoint;

type RecordedCalls = Arc<Mutex<Vec<(String, Value)>>>;

fn runtime_with(sources: Vec<&str>, parameters: Vec<&str>) -> RuntimeDescription {
    RuntimeDescription {
        instance_id: "inst-1".into(),
        session_create: json!({ "sources": sources, "parameters": parameters }),
        ..Default::default()
    }
}

async fn accept_gateway_ws(
    listener: &TcpListener,
    session_authority: bool,
) -> WebSocketStream<TcpStream> {
    let (stream, _) = listener.accept().await.unwrap();
    // Echo the client's requested subprotocol, as a real Hermes gateway does.
    let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
        let first = req
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|h| h.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(Ok(hv)) = first.map(str::parse) {
            resp.headers_mut().insert("sec-websocket-protocol", hv);
        }
        Ok(resp)
    })
    .await
    .unwrap();
    let ready = json!({
        "jsonrpc": "2.0", "method": "gateway.ready",
        "params": {"session_authority": session_authority}
    });
    let msg = Message::Text(format!("{ready}\n").into());
    ws.send(msg).await.unwrap();
    ws
}

async fn connect_gateway(addr: SocketAddr) -> GatewayConnection {
    let ep = AgentEndpoint::new("gw", "GW", format!("http://{addr}"));
    let http = GatewayHttpClient::new(ep, GatewayCredentials::default()).unwrap();
    let auth = WsAuth::Token(String::new());
    GatewayClient::new()
        .unwrap()
        .connect_with_http(&http, &auth)
        .await
        .unwrap()
}

async fn spawn_recording_gateway(
    session_authority: bool,
    expected_calls: usize,
    first_sid: &'static str,
) -> (SocketAddr, RecordedCalls, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    let server = tokio::spawn(async move {
        let mut ws = accept_gateway_ws(&listener, session_authority).await;
        let mut handled = 0usize;
        while let Some(Ok(Message::Text(txt))) = ws.next().await {
            for frame in crate::protocol::parse_ndjson_frames(&txt).unwrap() {
                if let IncomingFrame::ServerRequest(req) = frame {
                    let params = req.params.clone().unwrap_or(Value::Null);
                    let forbidden = if session_authority {
                        "idempotency_key"
                    } else {
                        "request_id"
                    };
                    if req.method == "session.create" && params.get(forbidden).is_some() {
                        let err = json!({
                            "jsonrpc": "2.0", "id": req.id,
                            "error": {"code": 4000, "message": "extra_forbidden"}
                        });
                        let msg = Message::Text(format!("{err}\n").into());
                        ws.send(msg).await.unwrap();
                        continue;
                    }
                    recorded.lock().unwrap().push((req.method.clone(), params));
                    if expected_calls == 0 {
                        let _ = ws.send(Message::Close(None)).await;
                        return;
                    }
                    handled += 1;
                    let sid = if handled == 1 {
                        first_sid.to_string()
                    } else {
                        format!("rt-{handled}")
                    };
                    let result = match req.method.as_str() {
                        "session.create" => json!({"session_id": sid, "stored_session_id": null}),
                        "config.set" | "session.interrupt" => json!({"ok": true}),
                        "session.transcript" => json!({
                            "items": [{"row_id": 1, "role": "user", "text": "hi"}],
                            "next_cursor": "cur-2", "has_more": true
                        }),
                        other => panic!("unexpected rpc {other}"),
                    };
                    let resp = RpcResponse::ok(req.id, result).to_ndjson_line().unwrap();
                    ws.send(Message::Text(resp.into())).await.unwrap();
                    if handled == expected_calls {
                        return;
                    }
                }
            }
        }
    });
    (addr, calls, server)
}

#[test]
fn session_create_sends_request_id_and_advertised_keys_only() {
    let rt = runtime_with(vec!["tui", "desktop"], vec!["title", "model"]);
    let plan = build_session_create_params(
        Some(&rt),
        Some(" req-1 "),
        Some(" My Chat "),
        Some("yumeko"),
        Some("gpt-5"),
        Some("high"),
    );
    assert_eq!(
        plan.params,
        json!({"source": "desktop", "request_id": "req-1", "title": "My Chat", "model": "gpt-5"})
    );
    assert!(plan.params.get("profile").is_none());
    assert!(plan.params.get("reasoning").is_none());
    assert_eq!(plan.deferred_reasoning.as_deref(), Some("high"));
}

#[test]
fn session_create_omits_unchecked_reasoning_when_runtime_unknown() {
    let plan = build_session_create_params(
        None,
        Some("req-2"),
        None,
        Some("yumeko"),
        Some("gpt-5"),
        Some("medium"),
    );
    assert_eq!(
        plan.params,
        json!({"source": "gui", "request_id": "req-2", "profile": "yumeko", "model": "gpt-5"})
    );
    assert!(plan.params.get("reasoning").is_none());
    assert_eq!(plan.deferred_reasoning.as_deref(), Some("medium"));
}

#[test]
fn session_create_sends_reasoning_when_explicitly_advertised() {
    let rt = runtime_with(vec!["gui"], vec!["title", "profile", "model", "reasoning"]);
    let plan = build_session_create_params(
        Some(&rt),
        Some("req-3"),
        Some("Chat"),
        Some("work"),
        Some("gpt-5"),
        Some("high"),
    );
    assert_eq!(
        plan.params,
        json!({
            "source": "gui", "request_id": "req-3", "title": "Chat",
            "profile": "work", "model": "gpt-5", "reasoning": "high",
        })
    );
    assert_eq!(plan.deferred_reasoning, None);
}

#[test]
fn session_create_plan_uses_idempotency_key_or_omits_blank_when_non_authority() {
    let plan = build_session_create_params(
        None,
        Some(" uuid-42 "),
        Some(" Direct "),
        Some(" yumeko "),
        Some(" gpt-5 "),
        Some(" high "),
    )
    .with_session_authority(false);
    assert_eq!(
        plan.params,
        json!({
            "source": "gui", "idempotency_key": "uuid-42",
            "title": "Direct", "profile": "yumeko", "model": "gpt-5",
        })
    );
    assert!(plan.params.get("request_id").is_none());
    assert_eq!(plan.deferred_reasoning.as_deref(), Some("high"));
    for empty_id in [Some("   "), None] {
        let omitted = build_session_create_params(
            None,
            empty_id,
            Some("Untitled"),
            Some("yumeko"),
            Some("gpt-5"),
            None,
        )
        .with_session_authority(false);
        assert_eq!(
            omitted.params,
            json!({"source": "gui", "title": "Untitled", "profile": "yumeko", "model": "gpt-5"})
        );
        assert!(omitted.params.get("idempotency_key").is_none());
        assert!(omitted.params.get("request_id").is_none());
    }
}

#[tokio::test]
async fn session_create_applies_deferred_reasoning_via_config_set_over_ws() {
    let (addr, calls, server) = spawn_recording_gateway(true, 2, "rt-77").await;
    let conn = connect_gateway(addr).await;
    conn.set_runtime_description(runtime_with(
        vec!["desktop", "gui"],
        vec!["title", "profile", "model"],
    ));
    let created = conn
        .session_create(
            Some("req-ws-1"),
            Some("Research"),
            Some("yumeko"),
            Some("gpt-5"),
            Some("high"),
        )
        .await
        .unwrap();
    assert_eq!(created["session_id"], "rt-77");
    conn.close().await.unwrap();
    server.await.unwrap();
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 2);
    let expected_create = json!({
        "source": "desktop", "request_id": "req-ws-1",
        "title": "Research", "profile": "yumeko", "model": "gpt-5",
    });
    assert_eq!(log[0], ("session.create".to_string(), expected_create));
    let cfg =
        json!({"session_id": "rt-77", "key": "reasoning", "value": "high", "profile": "yumeko"});
    assert_eq!(log[1], ("config.set".to_string(), cfg));
}

#[tokio::test]
async fn session_create_authority_without_metadata_uses_request_id_over_ws() {
    let (addr, calls, server) = spawn_recording_gateway(true, 2, "rt-1").await;
    let conn = connect_gateway(addr).await;
    let created = conn
        .session_create(
            Some("uuid-auth-1"),
            Some("Ops"),
            Some("yumeko"),
            Some("gpt-5"),
            Some("medium"),
        )
        .await
        .unwrap();
    assert_eq!(created["session_id"], "rt-1");
    conn.close().await.unwrap();
    server.await.unwrap();
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 2);
    let expected_create = json!({
        "source": "gui", "request_id": "uuid-auth-1",
        "title": "Ops", "profile": "yumeko", "model": "gpt-5",
    });
    assert_eq!(log[0], ("session.create".to_string(), expected_create));
    let cfg = json!({
        "session_id": "rt-1", "key": "reasoning", "value": "medium", "profile": "yumeko",
    });
    assert_eq!(log[1], ("config.set".to_string(), cfg));
}

#[tokio::test]
async fn session_create_non_authority_without_metadata_uses_idempotency_key_over_ws() {
    let (addr, calls, server) = spawn_recording_gateway(false, 3, "rt-1").await;
    let conn = connect_gateway(addr).await;
    let first = conn
        .session_create(
            Some(" uuid-na-1 "),
            Some("Direct"),
            Some("yumeko"),
            Some("gpt-5"),
            Some("high"),
        )
        .await
        .unwrap();
    assert_eq!(first["session_id"], "rt-1");
    let second = conn
        .session_create(
            Some("   "),
            Some("Quick Chat"),
            Some("yumeko"),
            Some("gpt-5"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(second["session_id"], "rt-3");
    conn.close().await.unwrap();
    server.await.unwrap();
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 3);
    let expected_first = json!({
        "source": "gui", "idempotency_key": "uuid-na-1",
        "title": "Direct", "profile": "yumeko", "model": "gpt-5",
    });
    assert_eq!(log[0], ("session.create".to_string(), expected_first));
    let cfg =
        json!({"session_id": "rt-1", "key": "reasoning", "value": "high", "profile": "yumeko"});
    assert_eq!(log[1], ("config.set".to_string(), cfg));
    let second_req = json!({
        "source": "gui", "title": "Quick Chat", "profile": "yumeko", "model": "gpt-5",
    });
    assert_eq!(log[2], ("session.create".to_string(), second_req));
}

#[tokio::test]
async fn session_create_does_not_retry_on_transport_error() {
    let (addr, calls, server) = spawn_recording_gateway(false, 0, "rt-1").await;
    let conn = connect_gateway(addr).await;
    conn.set_runtime_description(runtime_with(
        vec!["desktop", "gui"],
        vec!["title", "profile", "model", "reasoning"],
    ));
    let err = conn
        .session_create(
            Some("uuid-drop-1"),
            Some("Chat"),
            Some("work"),
            Some("gpt-5"),
            Some("low"),
        )
        .await;
    assert!(err.is_err());
    server.await.unwrap();
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 1);
    let expected = json!({
        "source": "desktop", "idempotency_key": "uuid-drop-1",
        "title": "Chat", "profile": "work", "model": "gpt-5", "reasoning": "low",
    });
    assert_eq!(log[0], ("session.create".to_string(), expected));
}

#[test]
fn session_interrupt_passes_profile_on_canonical_and_legacy() {
    assert_eq!(
        build_session_interrupt_params(true, "s-1", 4, Some(" yumeko ")),
        json!({"session_id": "s-1", "execution_generation": 4, "profile": "yumeko"})
    );
    assert_eq!(
        build_session_interrupt_params(false, "s-1", 4, Some("yumeko")),
        json!({"session_id": "s-1", "profile": "yumeko"})
    );
    assert_eq!(
        build_session_interrupt_params(true, "s-1", 4, Some("  ")),
        json!({"session_id": "s-1", "execution_generation": 4})
    );
}

#[tokio::test]
async fn session_interrupt_rpc_sends_profile_over_ws() {
    let (addr, calls, server) = spawn_recording_gateway(true, 1, "rt-1").await;
    let conn = connect_gateway(addr).await;
    let res = conn
        .session_interrupt("s-9", 5, Some("work"))
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    conn.close().await.unwrap();
    server.await.unwrap();
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 1);
    let expected = json!({"session_id": "s-9", "execution_generation": 5, "profile": "work"});
    assert_eq!(log[0], ("session.interrupt".to_string(), expected));
}

#[test]
fn session_transcript_params_handle_profile_cursor_and_limit() {
    assert_eq!(
        build_session_transcript_params("s-1", Some("cur-9"), Some(50), Some(" yumeko ")),
        json!({"session_id": "s-1", "cursor": "cur-9", "limit": 50, "profile": "yumeko"})
    );
    assert_eq!(
        build_session_transcript_params("s-1", Some("  "), None, Some("   ")),
        json!({"session_id": "s-1"})
    );
}

#[tokio::test]
async fn session_transcript_and_with_profile_serialize_over_ws() {
    let (addr, calls, server) = spawn_recording_gateway(true, 3, "rt-1").await;
    let conn = connect_gateway(addr).await;
    let p1 = conn
        .session_transcript("s-legacy", Some("c-1"), Some(20))
        .await
        .unwrap();
    assert_eq!(p1.items.len(), 1);
    assert_eq!(p1.next_cursor.as_deref(), Some("cur-2"));
    assert!(p1.has_more);
    let p2 = conn
        .session_transcript_with_profile("s-prof", Some("c-2"), Some(50), Some(" work "))
        .await;
    assert_eq!(p2.unwrap().items.len(), 1);
    let p3 = conn
        .session_transcript_with_profile("s-blank", None, Some(10), Some("  "))
        .await;
    assert!(p3.is_ok());
    conn.close().await.unwrap();
    server.await.unwrap();
    let log = calls.lock().unwrap();
    assert_eq!(log.len(), 3);
    assert_eq!(log[0].0, "session.transcript");
    assert_eq!(
        log[0].1,
        json!({"session_id": "s-legacy", "cursor": "c-1", "limit": 20})
    );
    let want1 = json!({"session_id": "s-prof", "cursor": "c-2", "limit": 50, "profile": "work"});
    assert_eq!(log[1], ("session.transcript".to_string(), want1));
    assert_eq!(log[2].0, "session.transcript");
    assert_eq!(log[2].1, json!({"session_id": "s-blank", "limit": 10}));
}
