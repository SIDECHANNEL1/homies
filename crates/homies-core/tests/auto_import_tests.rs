use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use homies_core::auto_import::{
    parse_conduit_connection_json, parse_dotenv_map, AutoImportPaths, DiscoveredGateway,
};
use homies_core::{CoreCommand, HomiesEngine, LocalIndexStore};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayAuthMode, IncomingFrame, RpcNotification,
    RpcResponse, GATEWAY_SUBPROTOCOL,
};
use homies_security::{MasterKey, MemoryKeyStore};
use serde_json::json;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::http::header::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

async fn spawn_auth_mock_gateway(expected_user: &str, expected_pass: &str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let user = expected_user.to_string();
    let pass = expected_pass.to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let u = user.clone();
            let p = pass.clone();
            tokio::spawn(async move {
                let _ = serve_auth_gateway(stream, u, p).await;
            });
        }
    });
    addr
}

async fn serve_auth_gateway(
    mut stream: TcpStream,
    expected_user: String,
    expected_pass: String,
) -> Result<(), String> {
    let mut peek = [0u8; 512];
    let n = stream.peek(&mut peek).await.map_err(|e| e.to_string())?;
    let head = String::from_utf8_lossy(&peek[..n]);
    if head.starts_with("GET /api/ws") {
        let ws = accept_hdr_async(stream, |_: &Request, mut resp: Response| {
            resp.headers_mut().insert(
                "Sec-WebSocket-Protocol",
                HeaderValue::from_static(GATEWAY_SUBPROTOCOL),
            );
            Ok(resp)
        })
        .await
        .map_err(|e| e.to_string())?;
        let (mut sink, mut reader) = ws.split();
        let ready = RpcNotification::new(
            "event",
            Some(json!({"type": "gateway.ready", "payload": {"session_authority": true}})),
        )
        .to_ndjson_line()
        .unwrap();
        sink.send(Message::Text(ready.into()))
            .await
            .map_err(|e| e.to_string())?;
        while let Some(Ok(Message::Text(txt))) = reader.next().await {
            for frame in parse_ndjson_frames(&txt).map_err(|e| e.to_string())? {
                if let IncomingFrame::ServerRequest(req) = frame {
                    let res = match req.method.as_str() {
                        "profiles.list" => {
                            json!({"profiles": [{"name": "default", "display_name": "Local", "active": true}]})
                        }
                        "session.list" => json!({"sessions": []}),
                        "subagent.list" => json!({"subagents": []}),
                        _ => json!({"ok": true}),
                    };
                    let reply = RpcResponse::ok(req.id, res).to_ndjson_line().unwrap();
                    sink.send(Message::Text(reply.into()))
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        return Ok(());
    }

    let mut buf = vec![0u8; 8192];
    let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
    let raw = String::from_utf8_lossy(&buf[..n]);
    let req_line = raw.lines().next().unwrap_or("");
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");

    let (status, json_body, extra_hdr) = if req_line.starts_with("GET /api/health") {
        (
            "200 OK",
            json!({"ok": true, "version": "0.24.0", "auth_required": true}),
            "",
        )
    } else if req_line.starts_with("POST /auth/password-login") {
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
        let u_ok = parsed.get("username").and_then(|v| v.as_str()) == Some(expected_user.as_str());
        let p_ok = parsed.get("password").and_then(|v| v.as_str()) == Some(expected_pass.as_str());
        if u_ok && p_ok {
            (
                "200 OK",
                json!({"ok": true}),
                "Set-Cookie: hermes_session=ok; Path=/; HttpOnly\r\n",
            )
        } else {
            ("401 Unauthorized", json!({"detail": "bad creds"}), "")
        }
    } else if req_line.starts_with("GET /api/auth/me") {
        (
            "200 OK",
            json!({"user_id": expected_user, "display_name": expected_user, "provider": "basic"}),
            "",
        )
    } else if req_line.starts_with("POST /api/auth/ws-ticket") {
        (
            "200 OK",
            json!({"ticket": "tick-auto-1", "expires_in": 60}),
            "",
        )
    } else {
        ("404 Not Found", json!({"detail": "not found"}), "")
    };

    let body_str = json_body.to_string();
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_hdr}Connection: close\r\n\r\n{body_str}",
        body_str.len()
    );
    stream
        .write_all(resp.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::test]
async fn auto_import_discovers_local_hermes_and_conduit_hosts_and_redacts_secrets() {
    let dir = tempdir().unwrap();
    let hermes_dir = dir.path().join(".hermes");
    std::fs::create_dir_all(&hermes_dir).unwrap();
    std::fs::write(
        hermes_dir.join(".env"),
        "export HERMES_DASHBOARD_BASIC_AUTH_USERNAME='alice'\nHERMES_DASHBOARD_BASIC_AUTH_PASSWORD=\"super-secret-pass\"\n",
    )
    .unwrap();

    let env_map = parse_dotenv_map(&hermes_dir.join(".env"));
    assert_eq!(
        env_map.get("HERMES_DASHBOARD_BASIC_AUTH_USERNAME").unwrap(),
        "alice"
    );
    assert_eq!(
        env_map.get("HERMES_DASHBOARD_BASIC_AUTH_PASSWORD").unwrap(),
        "super-secret-pass"
    );

    let local_addr = spawn_auth_mock_gateway("alice", "super-secret-pass").await;
    let remote_v10_addr = spawn_auth_mock_gateway("bob", "manual-pass-99").await;

    let conduit_json_path = dir.path().join("connection.json");
    // "v10" prefix in base64 (`djEwAAAA`) simulates Electron safeStorage ciphertext.
    std::fs::write(
        &conduit_json_path,
        json!({
            "version": 2,
            "hosts": [
                {
                    "url": format!("http://127.0.0.1:{}", remote_v10_addr.port()),
                    "method": "password",
                    "username": "bob",
                    "name": "Conduit Node",
                    "secrets": "djEwQUFBQUJDREU="
                },
                {
                    "url": "https://plain.example.test",
                    "method": "token",
                    "name": "Plain Host",
                    "secrets": { "token": "tok-plain-123" }
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let parsed = parse_conduit_connection_json(&conduit_json_path);
    assert_eq!(parsed.len(), 2);
    assert!(parsed[0].needs_credentials);
    assert!(!parsed[0].endpoint.enabled);
    assert_eq!(parsed[0].endpoint.id, "conduit-node");
    assert!(!parsed[1].needs_credentials);
    assert_eq!(parsed[1].secret.as_deref(), Some("tok-plain-123"));

    // Verify Debug output redacts secrets cleanly.
    let debug_disc = format!(
        "{:?}",
        DiscoveredGateway {
            endpoint: AgentEndpoint::new("x", "X", "https://x.test")
                .with_auth_mode(GatewayAuthMode::Password),
            secret: Some("leak-check-secret".to_string()),
            source: "test",
            needs_credentials: false,
        }
    );
    assert!(!debug_disc.contains("leak-check-secret"));
    let debug_cmd = format!(
        "{:?}",
        CoreCommand::UpdateGatewaySecret {
            gateway_id: "conduit-node".to_string(),
            secret: "leak-check-cmd-secret".to_string(),
            cf_access_client_secret: Some("leak-cf-secret".to_string()),
        }
    );
    assert!(!debug_cmd.contains("leak-check-cmd-secret"));
    assert!(!debug_cmd.contains("leak-cf-secret"));

    // Now test full engine auto_import_from_paths with local_hermes + v10 Conduit host.
    let single_v10_json = dir.path().join("single_v10.json");
    std::fs::write(
        &single_v10_json,
        json!({
            "version": 2,
            "hosts": [
                {
                    "url": format!("http://127.0.0.1:{}", remote_v10_addr.port()),
                    "method": "password",
                    "username": "bob",
                    "name": "Conduit Node",
                    "secrets": "djEwQUFBQUJDREU="
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let keystore = Arc::new(MemoryKeyStore::new());
    let store = LocalIndexStore::open_at(
        dir.path().join("homies.sqlite3"),
        MasterKey::from_bytes([9u8; 32]),
    )
    .unwrap();
    let engine =
        Arc::new(HomiesEngine::new(keystore, store, MasterKey::from_bytes([9u8; 32])).unwrap());

    let paths = AutoImportPaths {
        conduit_connection_json: Some(single_v10_json),
        hermes_home: Some(hermes_dir),
        local_probe_urls: vec![format!("http://127.0.0.1:{}", local_addr.port())],
    };

    let summary = engine.auto_import_from_paths(&paths).await.unwrap();
    assert_eq!(summary.imported, 2);
    assert_eq!(summary.connected, 1);
    assert_eq!(summary.awaiting_credentials, 1);

    let snap = engine.snapshot().await;
    assert_eq!(snap.gateways.len(), 2);
    let local_gw = snap
        .gateways
        .iter()
        .find(|g| g.gateway_id == "local-hermes")
        .unwrap();
    assert!(local_gw.connected);
    let v10_gw = snap
        .gateways
        .iter()
        .find(|g| g.gateway_id == "conduit-node")
        .unwrap();
    assert!(!v10_gw.connected);
    assert!(v10_gw
        .last_error
        .as_deref()
        .unwrap()
        .contains("Conduit.app"));

    // Second scan skips already registered URLs cleanly.
    let second = engine.auto_import_from_paths(&paths).await.unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped_existing, 2);

    // Providing secret via UpdateGatewaySecret stores credential and connects live.
    engine
        .dispatch(CoreCommand::UpdateGatewaySecret {
            gateway_id: "conduit-node".to_string(),
            secret: "manual-pass-99".to_string(),
            cf_access_client_secret: None,
        })
        .await
        .unwrap();

    let after = engine.snapshot().await;
    let connected_v10 = after
        .gateways
        .iter()
        .find(|g| g.gateway_id == "conduit-node")
        .unwrap();
    assert!(connected_v10.enabled);
    assert!(connected_v10.connected);
    assert!(connected_v10.has_stored_secret);
    assert!(connected_v10.last_error.is_none());
}
