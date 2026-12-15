//! Real loopback TCP mock HTTP+WebSocket integration tests for `homies-hermes`.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    build_http_client, mint_gateway_ticket, parse_ndjson_frames, AgentEndpoint, GatewayClient,
    GatewayConfig, GatewayEvent, HermesError, IncomingFrame, RpcNotification, RpcRequest,
    RpcResponse, ServerPromptKind, GATEWAY_SUBPROTOCOL, GATEWAY_TICKET_SUBPROTOCOL_PREFIX,
    SESSION_TOKEN_HEADER,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::time::timeout;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::header::HeaderValue;
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

const VALID_SESSION_TOKEN: &str = "homies-test-session-token";
const FORBIDDEN_SESSION_TOKEN: &str = "homies-forbidden-session-token";

#[derive(Default)]
struct MockGatewayState {
    minted_tickets: Mutex<HashSet<String>>,
    ticket_counter: AtomicUsize,
    last_ticket_path: Mutex<Option<String>>,
    last_ws_protocols: Mutex<Option<String>>,
    capabilities_received: Mutex<Option<Value>>,
    server_request_replies: Mutex<HashMap<String, Value>>,
    pings_received: AtomicUsize,
    silent_handshake: bool,
    return_empty_ticket: bool,
}

async fn spawn_mock_gateway(state: Arc<MockGatewayState>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = Arc::clone(&state);
            tokio::spawn(async move {
                let _ = handle_tcp_connection(stream, st).await;
            });
        }
    });
    addr
}

async fn handle_tcp_connection(
    mut stream: TcpStream,
    state: Arc<MockGatewayState>,
) -> Result<(), String> {
    let mut peek_buf = [0u8; 512];
    let n = stream
        .peek(&mut peek_buf)
        .await
        .map_err(|e| e.to_string())?;
    let head = String::from_utf8_lossy(&peek_buf[..n]);
    if head.starts_with("POST ") {
        handle_http_ticket(&mut stream, state).await
    } else if head.starts_with("GET /api/ws") {
        handle_ws_connection(stream, state).await
    } else {
        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes()).await;
        Ok(())
    }
}

async fn handle_http_ticket(
    stream: &mut TcpStream,
    state: Arc<MockGatewayState>,
) -> Result<(), String> {
    let mut buf = vec![0u8; 4096];
    let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
    let req_text = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let path = request_line.split_whitespace().nth(1).unwrap_or_default();
    *state.last_ticket_path.lock().await = Some(path.to_string());

    let mut token_header = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case(SESSION_TOKEN_HEADER) {
                token_header = Some(v.trim().to_string());
            }
        }
    }

    let (status_line, body) = match token_header.as_deref() {
        Some(VALID_SESSION_TOKEN) if path.starts_with("/api/auth/ws-ticket") => {
            if state.return_empty_ticket {
                (
                    "HTTP/1.1 200 OK",
                    json!({"ticket": "   ", "expires_in": 30}).to_string(),
                )
            } else {
                let seq = state.ticket_counter.fetch_add(1, Ordering::SeqCst) + 1;
                let ticket = format!("tkt-{seq}");
                state.minted_tickets.lock().await.insert(ticket.clone());
                (
                    "HTTP/1.1 200 OK",
                    json!({"ticket": ticket, "expires_in": 30}).to_string(),
                )
            }
        }
        Some(FORBIDDEN_SESSION_TOKEN) => (
            "HTTP/1.1 403 Forbidden",
            json!({"error": "profile access denied"}).to_string(),
        ),
        _ => (
            "HTTP/1.1 401 Unauthorized",
            json!({"error": "untrusted-body-marker", "echo": token_header}).to_string(),
        ),
    };

    let http_resp = format!(
        "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream
        .write_all(http_resp.as_bytes())
        .await
        .map_err(|e| e.to_string())
}

async fn handle_ws_connection(
    stream: TcpStream,
    state: Arc<MockGatewayState>,
) -> Result<(), String> {
    let valid_tickets = state.minted_tickets.lock().await.clone();
    let captured_proto = Arc::new(std::sync::Mutex::new(None::<String>));
    let consumed_ticket = Arc::new(std::sync::Mutex::new(None::<String>));
    let cap_clone = Arc::clone(&captured_proto);
    let ticket_clone = Arc::clone(&consumed_ticket);

    let ws_stream = accept_hdr_async(stream, move |req: &Request, mut resp: Response| {
        let header = req
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        *cap_clone.lock().unwrap() = Some(header.clone());

        let parts: Vec<&str> = header.split(',').map(str::trim).collect();
        let has_proto = parts.contains(&GATEWAY_SUBPROTOCOL);
        let maybe_ticket = parts
            .iter()
            .find_map(|p| p.strip_prefix(GATEWAY_TICKET_SUBPROTOCOL_PREFIX));

        if !has_proto {
            let mut err = ErrorResponse::new(Some("missing subprotocol".to_string()));
            *err.status_mut() = StatusCode::BAD_REQUEST;
            return Err(err);
        }
        let Some(ticket) = maybe_ticket else {
            let mut err = ErrorResponse::new(Some("missing ticket subprotocol".to_string()));
            *err.status_mut() = StatusCode::UNAUTHORIZED;
            return Err(err);
        };
        if !valid_tickets.contains(ticket) {
            let mut err = ErrorResponse::new(Some("unknown or reused ticket".to_string()));
            *err.status_mut() = StatusCode::UNAUTHORIZED;
            return Err(err);
        }

        *ticket_clone.lock().unwrap() = Some(ticket.to_string());
        resp.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static(GATEWAY_SUBPROTOCOL),
        );
        Ok(resp)
    })
    .await
    .map_err(|e| e.to_string())?;

    let proto = captured_proto.lock().unwrap().take();
    if let Some(proto) = proto {
        *state.last_ws_protocols.lock().await = Some(proto);
    }
    let used = consumed_ticket.lock().unwrap().take();
    if let Some(used) = used {
        state.minted_tickets.lock().await.remove(&used);
    }

    let (mut sink, mut reader) = ws_stream.split();
    if state.silent_handshake {
        tokio::time::sleep(Duration::from_secs(2)).await;
        return Ok(());
    }

    let ready = RpcNotification::new(
        "gateway.ready",
        Some(json!({
            "protocol": GATEWAY_SUBPROTOCOL,
            "server_version": "0.9.0-test",
            "profile": "sister-alpha",
            "heartbeat_timeout_secs": 45
        })),
    )
    .to_ndjson_line()
    .unwrap();
    sink.send(Message::Text(ready.into()))
        .await
        .map_err(|e| e.to_string())?;

    while let Some(Ok(msg)) = reader.next().await {
        match msg {
            Message::Text(text) => {
                let frames = parse_ndjson_frames(&text).map_err(|e| e.to_string())?;
                for frame in frames {
                    match frame {
                        IncomingFrame::Notification(notif)
                            if notif.method == "client.capabilities" =>
                        {
                            *state.capabilities_received.lock().await = notif.params;
                        }
                        IncomingFrame::Response(resp) => {
                            state
                                .server_request_replies
                                .lock()
                                .await
                                .insert(resp.id.to_key(), resp.result.unwrap_or(Value::Null));
                        }
                        IncomingFrame::ServerRequest(req) => {
                            handle_rpc_request(req, &mut sink).await?;
                        }
                        _ => {}
                    }
                }
            }
            Message::Ping(payload) => {
                state.pings_received.fetch_add(1, Ordering::SeqCst);
                let _ = sink.send(Message::Pong(payload)).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}

async fn handle_rpc_request<S>(req: RpcRequest, sink: &mut S) -> Result<(), String>
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    match req.method.as_str() {
        "message.send" => {
            let reply = RpcResponse::ok(req.id, json!({"run_id": "run-1", "accepted": true}))
                .to_ndjson_line()
                .unwrap();
            sink.send(Message::Text(reply.into()))
                .await
                .map_err(|e| e.to_string())?;

            // Emit multi-line NDJSON stream (thinking, tool call, tool result, message delta, run status).
            let batch = [
                RpcNotification::new(
                    "thinking.delta",
                    Some(json!({"run_id": "run-1", "session_id": "sess-1", "text": "Checking files..."})),
                )
                .to_ndjson_line()
                .unwrap(),
                RpcNotification::new(
                    "tool.call",
                    Some(json!({"run_id": "run-1", "call_id": "call-1", "name": "terminal", "arguments": {"cmd": "ls"}})),
                )
                .to_ndjson_line()
                .unwrap(),
                RpcNotification::new(
                    "tool.result",
                    Some(json!({"run_id": "run-1", "call_id": "call-1", "name": "terminal", "output": {"exit_code": 0}, "is_error": false})),
                )
                .to_ndjson_line()
                .unwrap(),
                RpcNotification::new(
                    "message.delta",
                    Some(json!({"run_id": "run-1", "session_id": "sess-1", "text": "All clear."})),
                )
                .to_ndjson_line()
                .unwrap(),
                RpcNotification::new(
                    "run.status",
                    Some(json!({"run_id": "run-1", "status": "completed"})),
                )
                .to_ndjson_line()
                .unwrap(),
            ]
            .concat();
            sink.send(Message::Text(batch.into()))
                .await
                .map_err(|e| e.to_string())?;

            // Emit interactive srq-1 approval prompt + srq-2 clarify prompt followed by cancel.
            let srq1 = RpcRequest::new(
                "srq-1",
                "approval",
                Some(json!({
                    "prompt": "Run cargo test?",
                    "options": ["approve", "deny"],
                    "command": "cargo test"
                })),
            )
            .to_ndjson_line()
            .unwrap();
            let srq2 = RpcRequest::new(
                "srq-2",
                "clarify",
                Some(json!({
                    "prompt": "Pick deployment target",
                    "options": ["staging", "canary"]
                })),
            )
            .to_ndjson_line()
            .unwrap();
            let cancel = RpcNotification::new(
                "request.cancel",
                Some(json!({"request_id": "srq-2", "reason": "superseded"})),
            )
            .to_ndjson_line()
            .unwrap();
            sink.send(Message::Text(format!("{srq1}{srq2}{cancel}").into()))
                .await
                .map_err(|e| e.to_string())?;
        }
        "profiles.list" => {
            let reply = RpcResponse::ok(
                req.id,
                json!({
                    "profiles": [
                        {"name": "default", "display_name": "Main", "active": true, "model": "claude-4"},
                        {"name": "sister-alpha", "active": false}
                    ]
                }),
            )
            .to_ndjson_line()
            .unwrap();
            sink.send(Message::Text(reply.into()))
                .await
                .map_err(|e| e.to_string())?;
        }
        "session.transcript" => {
            let cursor = req
                .params
                .as_ref()
                .and_then(|p| p.get("cursor"))
                .and_then(Value::as_str);
            let page = match cursor {
                None => json!({
                    "items": [{"id": 1, "text": "hello"}, {"id": 2, "text": "world"}],
                    "next_cursor": "cur-page-2",
                    "has_more": true
                }),
                Some("cur-page-2") => json!({
                    "items": [{"id": 3, "text": "done"}],
                    "next_cursor": null,
                    "has_more": false
                }),
                Some(other) => {
                    let err =
                        RpcResponse::err(req.id, -32602, format!("unknown cursor {other}"), None)
                            .to_ndjson_line()
                            .unwrap();
                    sink.send(Message::Text(err.into()))
                        .await
                        .map_err(|e| e.to_string())?;
                    return Ok(());
                }
            };
            let reply = RpcResponse::ok(req.id, page).to_ndjson_line().unwrap();
            sink.send(Message::Text(reply.into()))
                .await
                .map_err(|e| e.to_string())?;
        }
        "subagent.list" => {
            let reply = RpcResponse::ok(
                req.id,
                json!({
                    "subagents": [
                        {"id": "sub-1", "role": "code-reviewer", "status": "running", "session_id": "sess-1"}
                    ]
                }),
            )
            .to_ndjson_line()
            .unwrap();
            sink.send(Message::Text(reply.into()))
                .await
                .map_err(|e| e.to_string())?;
        }
        "subagent.tail" => {
            let reply = RpcResponse::ok(req.id, json!({"lines": ["step 1", "step 2"]}))
                .to_ndjson_line()
                .unwrap();
            sink.send(Message::Text(reply.into()))
                .await
                .map_err(|e| e.to_string())?;
        }
        "subagent.steer" => {
            let msg = req
                .params
                .as_ref()
                .and_then(|p| p.get("message"))
                .cloned()
                .unwrap_or(Value::Null);
            let reply = RpcResponse::ok(req.id, json!({"steered": true, "message": msg}))
                .to_ndjson_line()
                .unwrap();
            sink.send(Message::Text(reply.into()))
                .await
                .map_err(|e| e.to_string())?;
        }
        "subagent.interrupt" => {
            let reply = RpcResponse::ok(req.id, json!({"interrupted": true}))
                .to_ndjson_line()
                .unwrap();
            sink.send(Message::Text(reply.into()))
                .await
                .map_err(|e| e.to_string())?;
        }
        other => {
            let err = RpcResponse::err(req.id, -32601, format!("method not found: {other}"), None)
                .to_ndjson_line()
                .unwrap();
            sink.send(Message::Text(err.into()))
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn ticket_mint_enforces_header_and_rejects_401_403_and_empty() {
    let state = Arc::new(MockGatewayState::default());
    let addr = spawn_mock_gateway(Arc::clone(&state)).await;
    let endpoint =
        AgentEndpoint::new("alpha", "Alpha", format!("http://{addr}")).with_profile("sister-alpha");
    let http = build_http_client().unwrap();

    let minted = mint_gateway_ticket(&http, &endpoint, VALID_SESSION_TOKEN)
        .await
        .unwrap();
    assert_eq!(minted.ticket, "tkt-1");
    assert_eq!(minted.expires_in, Some(30));
    assert_eq!(
        state.last_ticket_path.lock().await.as_deref(),
        Some("/api/auth/ws-ticket")
    );

    let err_401 = mint_gateway_ticket(&http, &endpoint, "wrong-token")
        .await
        .unwrap_err();
    assert!(matches!(
        err_401,
        HermesError::TicketMintFailed { status: 401, ref body }
            if !body.contains("wrong-token") && !body.contains("untrusted-body-marker")
    ));

    let client =
        homies_hermes::GatewayHttpClient::new(endpoint.clone(), Default::default()).unwrap();
    let cookie_error = client.mint_ws_ticket().await.unwrap_err();
    assert!(
        matches!(cookie_error, HermesError::TicketMintFailed { status: 401, ref body }
        if !body.contains("untrusted-body-marker"))
    );

    let err_403 = mint_gateway_ticket(&http, &endpoint, FORBIDDEN_SESSION_TOKEN)
        .await
        .unwrap_err();
    assert!(matches!(
        err_403,
        HermesError::TicketMintFailed { status: 403, ref body }
            if !body.contains("profile access denied")
    ));

    let empty_state = Arc::new(MockGatewayState {
        return_empty_ticket: true,
        ..Default::default()
    });
    let empty_addr = spawn_mock_gateway(empty_state).await;
    let empty_ep = AgentEndpoint::new("empty", "Empty", format!("http://{empty_addr}"));
    let err_empty = mint_gateway_ticket(&http, &empty_ep, VALID_SESSION_TOKEN)
        .await
        .unwrap_err();
    assert!(matches!(err_empty, HermesError::Protocol(_)));
}

#[tokio::test]
async fn full_gateway_lifecycle_streaming_prompts_and_fleet_rpcs() {
    let state = Arc::new(MockGatewayState::default());
    let addr = spawn_mock_gateway(Arc::clone(&state)).await;
    let endpoint = AgentEndpoint::new("alpha", "Sister Alpha", format!("http://{addr}"))
        .with_profile("sister-alpha");

    let client = GatewayClient::with_config(GatewayConfig {
        handshake_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        heartbeat_interval: Duration::from_millis(80),
        event_channel_capacity: 64,
    })
    .unwrap();

    let conn = client
        .connect(&endpoint, VALID_SESSION_TOKEN)
        .await
        .unwrap();
    assert!(conn.is_connected());
    assert_eq!(conn.endpoint_id(), "alpha");
    assert_eq!(
        conn.ready_payload().profile.as_deref(),
        Some("sister-alpha")
    );

    // Verify subprotocol header included both hermes-gateway-v1 and single-use ticket.
    let proto_hdr = state.last_ws_protocols.lock().await.clone().unwrap();
    assert!(proto_hdr.contains("hermes-gateway-v1"));
    assert!(proto_hdr.contains("hermes-gateway-ticket.tkt-1"));

    // Wait briefly for server to process client.capabilities notification.
    let mut caps = None;
    for _ in 0..20 {
        caps = state.capabilities_received.lock().await.clone();
        if caps.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(caps, Some(json!({"server_requests": true})));

    // Subscribe before sending message so we capture all streaming events and prompts.
    let mut events = conn.subscribe();
    let send_res = conn
        .send_message(Some("sess-1"), "Run checks")
        .await
        .unwrap();
    assert_eq!(send_res["run_id"], "run-1");

    let mut collected = Vec::new();
    for _ in 0..8 {
        let ev = timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        collected.push(ev);
    }

    assert!(matches!(
        &collected[0],
        GatewayEvent::ThinkingDelta { text, .. } if text == "Checking files..."
    ));
    assert!(matches!(
        &collected[1],
        GatewayEvent::ToolCall { call_id, name, .. } if call_id == "call-1" && name == "terminal"
    ));
    assert!(matches!(
        &collected[2],
        GatewayEvent::ToolResult { call_id, is_error, .. } if call_id == "call-1" && !is_error
    ));
    assert!(matches!(
        &collected[3],
        GatewayEvent::MessageDelta { text, .. } if text == "All clear."
    ));
    assert!(matches!(
        &collected[4],
        GatewayEvent::RunStatus { run_id, status, .. } if run_id == "run-1" && status == "completed"
    ));
    assert!(matches!(
        &collected[5],
        GatewayEvent::ServerRequest(req) if req.id == "srq-1" && req.kind == ServerPromptKind::Approval
    ));
    assert!(matches!(
        &collected[6],
        GatewayEvent::ServerRequest(req) if req.id == "srq-2" && req.kind == ServerPromptKind::Clarify
    ));
    assert_eq!(
        collected[7],
        GatewayEvent::RequestCancelled {
            request_id: "srq-2".to_string(),
            reason: Some("superseded".to_string()),
        }
    );

    // Respond to interactive srq-1 approval prompt and verify server received it.
    conn.respond_server_request("srq-1", json!({"approved": true}))
        .await
        .unwrap();
    let mut reply = None;
    for _ in 0..20 {
        reply = state
            .server_request_replies
            .lock()
            .await
            .get("srq-1")
            .cloned();
        if reply.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(reply, Some(json!({"approved": true})));

    // Exercise profiles.list, paginated session.transcript, and subagent.* RPCs.
    let profiles = conn.profiles_list().await.unwrap();
    assert_eq!(profiles.len(), 2);
    assert_eq!(profiles[0].name, "default");
    assert!(profiles[0].active);

    let page1 = conn
        .session_transcript("sess-1", None, Some(2))
        .await
        .unwrap();
    assert_eq!(page1.items.len(), 2);
    assert!(page1.has_more);
    assert_eq!(page1.next_cursor.as_deref(), Some("cur-page-2"));

    let page2 = conn
        .session_transcript("sess-1", page1.next_cursor.as_deref(), Some(2))
        .await
        .unwrap();
    assert_eq!(page2.items.len(), 1);
    assert!(!page2.has_more);
    assert!(page2.next_cursor.is_none());

    let subagents = conn.subagent_list().await.unwrap();
    assert_eq!(subagents.len(), 1);
    assert_eq!(subagents[0].id, "sub-1");

    let tail = conn.subagent_tail("sub-1").await.unwrap();
    assert_eq!(tail["lines"][0], "step 1");

    let steer = conn
        .subagent_steer("sub-1", "focus on tests")
        .await
        .unwrap();
    assert_eq!(steer["steered"], true);
    assert_eq!(steer["message"], "focus on tests");

    let interrupt = conn.subagent_interrupt("sub-1").await.unwrap();
    assert_eq!(interrupt["interrupted"], true);

    // Verify JSON-RPC error responses surface cleanly.
    let rpc_err = conn.call_rpc("unknown.method", None).await.unwrap_err();
    assert!(matches!(
        rpc_err,
        HermesError::RpcError { code: -32601, .. }
    ));

    // Confirm periodic WebSocket Ping heartbeat reached the server.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(state.pings_received.load(Ordering::SeqCst) >= 1);

    // Single-use ticket reuse must fail WebSocket upgrade.
    let reuse_err = client
        .connect_with_ticket(&endpoint, "tkt-1")
        .await
        .unwrap_err();
    assert!(matches!(
        reuse_err,
        HermesError::AuthFailed { status: 401, ref body } if !body.contains("tkt-1")
    ));

    // Graceful close marks client disconnected.
    conn.close().await.unwrap();
    assert!(!conn.is_connected());
    let after_close = conn.profiles_list().await.unwrap_err();
    assert_eq!(after_close, HermesError::Disconnected);
}

#[tokio::test]
async fn handshake_times_out_when_gateway_ready_never_arrives() {
    let state = Arc::new(MockGatewayState {
        silent_handshake: true,
        ..Default::default()
    });
    let addr = spawn_mock_gateway(state).await;
    let endpoint = AgentEndpoint::new("silent", "Silent", format!("http://{addr}"));
    let client = GatewayClient::with_config(GatewayConfig {
        handshake_timeout: Duration::from_millis(120),
        request_timeout: Duration::from_secs(1),
        heartbeat_interval: Duration::from_secs(10),
        event_channel_capacity: 16,
    })
    .unwrap();

    let err = client
        .connect(&endpoint, VALID_SESSION_TOKEN)
        .await
        .unwrap_err();
    assert_eq!(err, HermesError::Timeout);
}
