//! Integration tests for Basic password auth, canonical event envelopes,
//! `groups.*` JSON-RPC methods, and `conduit_push` HTTP routes.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, DraftMemberInput, GatewayAuthMode, GatewayClient,
    GatewayConfig, GatewayCredentials, GatewayEvent, GatewayHttpClient, GatewayModelOptions,
    IncomingFrame, PromptSubmitRequest, RoomMemberInput, RpcNotification, RpcResponse, WsAuth,
    GATEWAY_SUBPROTOCOL,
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

#[derive(Default)]
struct ConduitServerState {
    tickets: Mutex<HashSet<String>>,
    ticket_seq: AtomicUsize,
    room_created: Mutex<Option<Value>>,
    draft_created: Mutex<Option<Value>>,
    last_copy_post: Mutex<Option<Value>>,
}

async fn spawn_conduit_server(state: Arc<ConduitServerState>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = Arc::clone(&state);
            tokio::spawn(async move {
                let _ = handle_conn(stream, st).await;
            });
        }
    });
    addr
}

async fn handle_conn(stream: TcpStream, state: Arc<ConduitServerState>) -> Result<(), String> {
    let mut peek = [0u8; 512];
    let n = stream.peek(&mut peek).await.map_err(|e| e.to_string())?;
    let head = String::from_utf8_lossy(&peek[..n]);
    if head.starts_with("GET /api/ws") {
        handle_ws(stream, state).await
    } else {
        handle_http(stream, state).await
    }
}

async fn handle_http(mut stream: TcpStream, state: Arc<ConduitServerState>) -> Result<(), String> {
    let mut buf = vec![0u8; 16384];
    let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
    let req = String::from_utf8_lossy(&buf[..n]);
    let (head_part, body_part) = req.split_once("\r\n\r\n").unwrap_or((&req, ""));
    let mut lines = head_part.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let full_path = parts.next().unwrap_or_default();
    let path = full_path.split('?').next().unwrap_or(full_path);

    let mut has_cookie = false;
    let mut has_conduit_hdr = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("cookie") && v.contains("hermes_session_at=at-123") {
                has_cookie = true;
            }
            if k.eq_ignore_ascii_case("x-conduit-client") && v.trim() == "conduit" {
                has_conduit_hdr = true;
            }
        }
    }

    if !has_conduit_hdr {
        return write_http(
            &mut stream,
            "400 Bad Request",
            &[],
            json!({"error": "missing conduit hdr"}),
        )
        .await;
    }

    match (method, path) {
        ("GET", "/api/health") => {
            write_http(&mut stream, "200 OK", &[], json!({"ok": true, "version": "0.24.0", "auth_required": true})).await
        }
        ("POST", "/auth/password-login") => {
            let body: Value = serde_json::from_str(body_part).unwrap_or_default();
            if body["username"] == "vvx" && body["password"] == "pass-ok" {
                write_http(
                    &mut stream,
                    "200 OK",
                    &["Set-Cookie: hermes_session_at=at-123; Path=/; HttpOnly"],
                    json!({"ok": true, "next": "/"}),
                )
                .await
            } else {
                write_http(&mut stream, "401 Unauthorized", &[], json!({"error": "bad_credentials"})).await
            }
        }
        ("GET", "/api/auth/me") if has_cookie => {
            write_http(
                &mut stream,
                "200 OK",
                &[],
                json!({"user_id": "vvx", "display_name": "VVX", "provider": "basic"}),
            )
            .await
        }
        ("POST", "/api/auth/ws-ticket") if has_cookie => {
            let seq = state.ticket_seq.fetch_add(1, Ordering::SeqCst) + 1;
            let ticket = format!("ws-tkt-{seq}");
            state.tickets.lock().await.insert(ticket.clone());
            write_http(&mut stream, "200 OK", &[], json!({"ticket": ticket, "ttl_seconds": 30})).await
        }
        ("GET", "/api/plugins/conduit_push/capabilities") if has_cookie => {
            write_http(&mut stream, "200 OK", &[], json!({"ok": true, "plugin_version": "0.247.3", "capabilities": ["e2e-v1"]})).await
        }
        ("GET", "/api/plugins/conduit_push/rooms/identity") if has_cookie => {
            write_http(&mut stream, "200 OK", &[], json!({"ok": true, "words": ["apple", "bridge", "cloud", "desk"], "crypto": true})).await
        }
        ("GET", "/api/plugins/conduit_push/rooms/setup") if has_cookie => {
            write_http(&mut stream, "200 OK", &[], json!({"ok": true, "ready": true, "needs": [], "blockers": []})).await
        }
        ("POST", "/api/plugins/conduit_push/rooms/drafts") if has_cookie => {
            let body: Value = serde_json::from_str(body_part).unwrap_or_default();
            *state.draft_created.lock().await = Some(body.clone());
            write_http(
                &mut stream,
                "200 OK",
                &[],
                json!({"ok": true, "draft": {"room_id": "conduit-room-1", "name": body["name"], "status": "waiting"}}),
            )
            .await
        }
        ("GET", "/api/plugins/conduit_push/rooms/copies") if has_cookie => {
            write_http(
                &mut stream,
                "200 OK",
                &[],
                json!({"ok": true, "copies": [{"room_id": "conduit-room-1", "name": "Ops Council", "link": "l1", "from": "meari", "status": "started", "last_seq": 3, "latest_seq": 3}]}),
            )
            .await
        }
        ("POST", "/api/plugins/conduit_push/rooms/copies/messages") if has_cookie => {
            let body: Value = serde_json::from_str(body_part).unwrap_or_default();
            *state.last_copy_post.lock().await = Some(body);
            write_http(&mut stream, "200 OK", &[], json!({"ok": true, "message": {"status": "sending", "seq": 4}})).await
        }
        _ => write_http(&mut stream, "404 Not Found", &[], json!({"error": "not_found"})).await,
    }
}

async fn write_http(
    stream: &mut TcpStream,
    status: &str,
    extra_headers: &[&str],
    body: Value,
) -> Result<(), String> {
    let body_str = body.to_string();
    let mut hdrs = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body_str.len()
    );
    for h in extra_headers {
        hdrs.push_str(h);
        hdrs.push_str("\r\n");
    }
    hdrs.push_str("\r\n");
    hdrs.push_str(&body_str);
    stream
        .write_all(hdrs.as_bytes())
        .await
        .map_err(|e| e.to_string())
}

async fn handle_ws(stream: TcpStream, state: Arc<ConduitServerState>) -> Result<(), String> {
    let valid_tickets = state.tickets.lock().await.clone();
    let used = Arc::new(std::sync::Mutex::new(None::<String>));
    let used_clone = Arc::clone(&used);

    let ws_stream = accept_hdr_async(stream, move |req: &Request, mut resp: Response| {
        let query = req.uri().query().unwrap_or_default();
        let ticket = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("ticket="))
            .unwrap_or_default();
        if !valid_tickets.contains(ticket) {
            let mut err = ErrorResponse::new(Some("unauthorized".into()));
            *err.status_mut() = StatusCode::UNAUTHORIZED;
            return Err(err);
        }
        *used_clone.lock().unwrap() = Some(ticket.to_string());
        resp.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static(GATEWAY_SUBPROTOCOL),
        );
        Ok(resp)
    })
    .await
    .map_err(|e| e.to_string())?;

    let used_ticket = used.lock().unwrap().take();
    if let Some(t) = used_ticket {
        state.tickets.lock().await.remove(&t);
    }

    let (mut sink, mut reader) = ws_stream.split();
    let ready = RpcNotification::new(
        "event",
        Some(json!({
            "type": "gateway.ready",
            "payload": {
                "server_version": "0.24.0",
                "replay_epoch": "ep-1",
                "session_authority": true
            }
        })),
    )
    .to_ndjson_line()
    .unwrap();
    sink.send(Message::Text(ready.into()))
        .await
        .map_err(|e| e.to_string())?;

    while let Some(Ok(Message::Text(text))) = reader.next().await {
        for frame in parse_ndjson_frames(&text).map_err(|e| e.to_string())? {
            if let IncomingFrame::ServerRequest(req) = frame {
                match req.method.as_str() {
                    "prompt.submit" => {
                        let sid = req
                            .params
                            .as_ref()
                            .and_then(|p| p["session_id"].as_str())
                            .unwrap_or("s1")
                            .to_string();
                        let ok = RpcResponse::ok(
                            req.id,
                            json!({"admission_id": "adm-1", "status": "queued"}),
                        )
                        .to_ndjson_line()
                        .unwrap();
                        sink.send(Message::Text(ok.into()))
                            .await
                            .map_err(|e| e.to_string())?;

                        let evs = [
                            RpcNotification::new("event", Some(json!({"type": "reasoning.delta", "session_id": sid, "payload": {"text": "Thinking..."}}))).to_ndjson_line().unwrap(),
                            RpcNotification::new("event", Some(json!({"type": "tool.start", "session_id": sid, "payload": {"tool_id": "t1", "name": "read_file", "args": {"path": "README.md"}}}))).to_ndjson_line().unwrap(),
                            RpcNotification::new("event", Some(json!({"type": "tool.complete", "session_id": sid, "payload": {"tool_id": "t1", "name": "read_file", "result": "ok"}}))).to_ndjson_line().unwrap(),
                            RpcNotification::new("event", Some(json!({"type": "message.delta", "session_id": sid, "payload": {"text": "Done!"}}))).to_ndjson_line().unwrap(),
                            RpcNotification::new("event", Some(json!({"type": "message.complete", "session_id": sid, "payload": {"text": "Done!", "status": "complete"}}))).to_ndjson_line().unwrap(),
                        ].concat();
                        sink.send(Message::Text(evs.into()))
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    "groups.capabilities" => {
                        let ok = RpcResponse::ok(req.id, json!({
                            "protocol_version": 2,
                            "driver": true,
                            "persistent_process": true,
                            "authority_gateway_id": "gw-alpha",
                            "room_link": {"enabled": false},
                            "features": ["room_identity"],
                            "methods": ["groups.list", "groups.create", "groups.state", "groups.send", "groups.log"],
                            "max_log_limit": 500,
                            "seatable_profiles": ["default", "research"]
                        })).to_ndjson_line().unwrap();
                        sink.send(Message::Text(ok.into()))
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    "groups.create" => {
                        *state.room_created.lock().await = req.params.clone();
                        let ok = RpcResponse::ok(
                            req.id,
                            json!({
                                "room": {
                                    "room_id": "conduit-room-1",
                                    "name": "Local Council",
                                    "members": [],
                                    "authority_gateway_id": "gw-alpha",
                                    "authority_epoch": 1,
                                    "revision": 1,
                                    "created_at": 1700.0,
                                    "updated_at": 1700.0
                                }
                            }),
                        )
                        .to_ndjson_line()
                        .unwrap();
                        sink.send(Message::Text(ok.into()))
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    "groups.list" => {
                        let ok = RpcResponse::ok(req.id, json!({"rooms": [], "next_offset": null}))
                            .to_ndjson_line()
                            .unwrap();
                        sink.send(Message::Text(ok.into()))
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                    _ => {
                        let ok = RpcResponse::ok(req.id, json!({"ok": true}))
                            .to_ndjson_line()
                            .unwrap();
                        sink.send(Message::Text(ok.into()))
                            .await
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn basic_password_auth_canonical_events_groups_and_conduit_http() {
    let state = Arc::new(ConduitServerState::default());
    let addr = spawn_conduit_server(Arc::clone(&state)).await;

    let endpoint = AgentEndpoint::new("m1n1", "M1N1", format!("http://{addr}"))
        .with_auth_mode(GatewayAuthMode::Password)
        .with_username("vvx");
    let creds = GatewayCredentials {
        username: Some("vvx".to_string()),
        secret: "pass-ok".to_string(),
        ..Default::default()
    };

    let mut http = GatewayHttpClient::new(endpoint, creds).unwrap();
    let (ws_auth, info) = http.authenticate_and_mint_ws_auth().await.unwrap();
    assert!(matches!(ws_auth, WsAuth::Ticket(_)));
    assert_eq!(info.user_id.as_deref(), Some("vvx"));
    assert_eq!(info.server_version.as_deref(), Some("0.24.0"));

    // Verify Conduit plugin HTTP endpoints work using the cookie jar.
    let caps = http.get_capabilities().await.unwrap();
    assert!(caps.ok);
    assert_eq!(caps.plugin_version.as_deref(), Some("0.247.3"));

    let ident = http.get_rooms_identity().await.unwrap();
    assert_eq!(
        ident.words.unwrap(),
        vec!["apple", "bridge", "cloud", "desk"]
    );

    let setup = http.get_rooms_setup(None).await.unwrap();
    assert!(setup.ready);

    let draft = http
        .create_room_draft(
            None,
            "Ops Council",
            &[DraftMemberInput {
                profile: "default".into(),
                handle: "m1n1".into(),
                display_name: "M1N1".into(),
                choices: None,
            }],
            &["link-1".into()],
            None,
        )
        .await
        .unwrap();
    assert_eq!(draft.room_id, "conduit-room-1");

    let copies = http.get_rooms_copies().await.unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].name, "Ops Council");

    let _ = http
        .post_room_copy_message("conduit-room-1", "evt-1", "@m1n1 ping")
        .await
        .unwrap();
    assert_eq!(
        state.last_copy_post.lock().await.as_ref().unwrap()["text"],
        "@m1n1 ping"
    );

    // Connect WebSocket with ticket and verify canonical event envelope + groups RPCs.
    let client = GatewayClient::with_config(GatewayConfig {
        handshake_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        ..Default::default()
    })
    .unwrap();
    let conn = client.connect_with_http(&http, &ws_auth).await.unwrap();
    assert!(conn.ready_payload().session_authority);

    let mut events = conn.subscribe();
    let _ = conn
        .prompt_submit(&PromptSubmitRequest {
            session_id: "s-42",
            text: "check",
            ..Default::default()
        })
        .await
        .unwrap();

    let mut seen_complete = false;
    for _ in 0..5 {
        let ev = timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(ev, GatewayEvent::MessageComplete { session_id: Some(ref sid), ref text, .. } if sid == "s-42" && text == "Done!")
        {
            seen_complete = true;
        }
    }
    assert!(seen_complete);

    let gcaps = conn.groups_capabilities(None).await.unwrap();
    assert_eq!(gcaps.authority_gateway_id, "gw-alpha");
    assert_eq!(
        gcaps.seatable_profiles.unwrap(),
        vec!["default", "research"]
    );

    let created = conn
        .groups_create(
            "local-1",
            "Local Council",
            &[
                RoomMemberInput {
                    member_id: Some("default".into()),
                    profile: Some("default".into()),
                    handle: Some("main".into()),
                    display_name: Some("Main".into()),
                    target: None,
                },
                RoomMemberInput {
                    member_id: Some("research".into()),
                    profile: Some("research".into()),
                    handle: Some("research".into()),
                    display_name: Some("Research".into()),
                    target: None,
                },
            ],
            None,
        )
        .await
        .unwrap();
    assert_eq!(created.room_id, "conduit-room-1");

    let list = conn.groups_list(false, None, None, None).await.unwrap();
    assert!(list.rooms.is_empty());

    conn.close().await.unwrap();
}

#[tokio::test]
async fn legacy_gateway_mode_omits_canonical_fields_and_parses_id_rows() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let ws = accept_hdr_async(stream, |_: &Request, mut resp: Response| {
                resp.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    HeaderValue::from_static(GATEWAY_SUBPROTOCOL),
                );
                Ok(resp)
            })
            .await
            .unwrap();
            let (mut sink, mut reader) = ws.split();
            let ready = RpcNotification::new(
                "event",
                Some(json!({"type": "gateway.ready", "payload": {"session_authority": false}})),
            )
            .to_ndjson_line()
            .unwrap();
            sink.send(Message::Text(ready.into())).await.unwrap();

            while let Some(Ok(Message::Text(txt))) = reader.next().await {
                for frame in parse_ndjson_frames(&txt).unwrap() {
                    if let IncomingFrame::ServerRequest(req) = frame {
                        let p = req.params.unwrap_or_default();
                        let reply = match req.method.as_str() {
                            "session.list" => {
                                assert!(
                                    p.get("scope").is_none(),
                                    "legacy session.list forbids scope"
                                );
                                assert!(
                                    p.get("offset").is_none(),
                                    "legacy session.list forbids offset"
                                );
                                RpcResponse::ok(
                                    req.id,
                                    json!({"sessions": [{"id": "s-legacy", "title": "Legacy Chat", "preview": "hi"}]}),
                                )
                            }
                            "session.active_list" => {
                                assert!(
                                    p.get("scope").is_none(),
                                    "legacy session.active_list forbids scope"
                                );
                                assert!(
                                    p.get("limit").is_none(),
                                    "legacy session.active_list forbids limit"
                                );
                                RpcResponse::ok(
                                    req.id,
                                    json!({"sessions": [{
                                        "id": "rt-legacy",
                                        "session_key": "s-legacy",
                                        "status": "working",
                                        "title": "Legacy Chat",
                                        "preview": "hi"
                                    }]}),
                                )
                            }
                            "prompt.submit" => {
                                assert!(
                                    p.get("submission_id").is_none(),
                                    "legacy prompt.submit forbids submission_id"
                                );
                                assert!(
                                    p.get("surface").is_none(),
                                    "legacy prompt.submit forbids surface"
                                );
                                RpcResponse::ok(req.id, json!({"status": "streaming"}))
                            }
                            _ => RpcResponse::ok(req.id, json!({"ok": true})),
                        };
                        sink.send(Message::Text(reply.to_ndjson_line().unwrap().into()))
                            .await
                            .unwrap();
                    }
                }
            }
        }
    });

    let ep = AgentEndpoint::new("legacy", "Legacy", format!("http://{addr}"));
    let client = GatewayClient::with_config(GatewayConfig {
        handshake_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        ..Default::default()
    })
    .unwrap();
    let http = GatewayHttpClient::new(ep, GatewayCredentials::default()).unwrap();
    let conn = client
        .connect_with_http(&http, &WsAuth::Token(String::new()))
        .await
        .unwrap();
    assert!(!conn.is_session_authority());

    let stored = conn.sessions_list("stored", 50, false, None).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].effective_id(), "s-legacy");
    assert_eq!(stored[0].preview.as_deref(), Some("hi"));

    let live = conn.sessions_list("live", 50, false, None).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].effective_id(), "rt-legacy");
    assert_eq!(live[0].resolved_id.as_deref(), Some("s-legacy"));
    assert!(live[0].running);
    assert_eq!(live[0].preview.as_deref(), Some("hi"));

    let sub = conn
        .prompt_submit(&PromptSubmitRequest {
            session_id: "s-legacy",
            text: "hello",
            submission_id: Some("sub-1"),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(sub["status"], "streaming");
    conn.close().await.unwrap();
}

#[test]
fn gateway_model_options_deserializes_provider_catalog_and_capabilities() {
    let payload = json!({
        "model": "group/makima",
        "provider": "sibyl",
        "providers": [
            {
                "slug": "sibyl",
                "name": "Sibyl Pool",
                "is_current": true,
                "models": ["group/makima", "group/yvng-1984"],
                "capabilities": {
                    "group/makima": { "reasoning": true, "fast": true },
                    "group/yvng-1984": { "reasoning": true, "fast": false }
                }
            },
            {
                "slug": "anthropic",
                "name": "Anthropic",
                "is_current": false,
                "models": ["claude-sonnet-4"],
                "capabilities": {
                    "claude-sonnet-4": { "reasoning": true, "fast": false }
                }
            }
        ]
    });

    let opts: GatewayModelOptions = serde_json::from_value(payload).unwrap();
    assert_eq!(opts.model.as_deref(), Some("group/makima"));
    assert_eq!(opts.provider.as_deref(), Some("sibyl"));
    assert_eq!(opts.providers.len(), 2);
    assert!(opts.providers[0].is_current);
    assert_eq!(opts.providers[0].slug, "sibyl");
    assert_eq!(
        opts.providers[0].models,
        vec!["group/makima", "group/yvng-1984"]
    );
    assert!(opts.providers[0].capabilities["group/makima"].reasoning);
    assert!(opts.providers[0].capabilities["group/makima"].fast);
    assert!(!opts.providers[1].is_current);
}
