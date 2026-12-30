//! End-to-end offline HTTP + WebSocket regression tests for secure gateway lifecycle,
//! keystore hygiene, cross-destination credential-reuse prevention, partial-failure rollback,
//! non-persisting connection testing, and disabled-endpoint invariants.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use homies_hermes::{
    parse_ndjson_frames, AgentEndpoint, GatewayAuthMode, IncomingFrame, RpcResponse,
    GATEWAY_SUBPROTOCOL,
};
use homies_security::{KeyStore, MasterKey, MemoryKeyStore, SecurityError, StoredSecret};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

use crate::dto::{CoreCommand, CoreEvent};
use crate::engine::{gateway_cf_secret_account, gateway_secret_account, HomiesEngine};
use crate::store::LocalIndexStore;

#[derive(Default)]
struct RecordedGatewayTraffic {
    http_headers: Mutex<Vec<(String, HashMap<String, String>)>>,
    login_bodies: Mutex<Vec<Value>>,
    ws_query_and_headers: Mutex<Vec<(String, HashMap<String, String>)>>,
    active_ws_connections: AtomicUsize,
}

struct MockFullGateway {
    base_url: String,
    reject_all: Arc<AtomicBool>,
    redirect_to: Arc<Mutex<Option<String>>>,
    traffic: Arc<RecordedGatewayTraffic>,
}

impl MockFullGateway {
    async fn spawn(
        expected_token: Option<&str>,
        expected_basic: Option<(&str, &str)>,
        expected_cf: Option<(&str, &str)>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let expected_tok = expected_token.map(str::to_string);
        let expected_pw = expected_basic.map(|(u, p)| (u.to_string(), p.to_string()));
        let expected_cf_pair = expected_cf.map(|(i, s)| (i.to_string(), s.to_string()));
        let reject_all = Arc::new(AtomicBool::new(false));
        let redirect_to: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let traffic = Arc::new(RecordedGatewayTraffic::default());

        let tok_ref = expected_tok.clone();
        let pw_ref = expected_pw.clone();
        let cf_ref = expected_cf_pair.clone();
        let rej_ref = Arc::clone(&reject_all);
        let redir_ref = Arc::clone(&redirect_to);
        let traf_ref = Arc::clone(&traffic);

        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut peek_buf = [0u8; 2048];
                let Ok(n) = stream.peek(&mut peek_buf).await else {
                    continue;
                };
                let preview = String::from_utf8_lossy(&peek_buf[..n]).to_ascii_lowercase();
                let is_ws_upgrade = preview.contains("upgrade: websocket");
                let reject = rej_ref.load(Ordering::SeqCst);
                let redirect = redir_ref.lock().unwrap().clone();

                if is_ws_upgrade && !reject && redirect.is_none() {
                    handle_ws_upgrade(
                        stream,
                        Arc::clone(&traf_ref),
                        cf_ref.clone(),
                        tok_ref.clone(),
                    )
                    .await;
                } else {
                    handle_http_conn(
                        stream,
                        Arc::clone(&traf_ref),
                        tok_ref.clone(),
                        pw_ref.clone(),
                        cf_ref.clone(),
                        reject,
                        redirect,
                    )
                    .await;
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            reject_all,
            redirect_to,
            traffic,
        }
    }
}

async fn handle_ws_upgrade(
    stream: TcpStream,
    traffic: Arc<RecordedGatewayTraffic>,
    expected_cf: Option<(String, String)>,
    expected_tok: Option<String>,
) {
    let traf_hdr = Arc::clone(&traffic);
    let ws_res = accept_hdr_async(stream, move |req: &Request, mut resp: Response| {
        let query = req.uri().query().unwrap_or("").to_string();
        let mut hdrs = HashMap::new();
        for (k, v) in req.headers() {
            if let Ok(s) = v.to_str() {
                hdrs.insert(k.as_str().to_ascii_lowercase(), s.to_string());
            }
        }
        traf_hdr
            .ws_query_and_headers
            .lock()
            .unwrap()
            .push((query.clone(), hdrs.clone()));

        if let Some((cid, csec)) = &expected_cf {
            if hdrs.get("cf-access-client-id").map(String::as_str) != Some(cid.as_str())
                || hdrs.get("cf-access-client-secret").map(String::as_str) != Some(csec.as_str())
            {
                return Err(http_403_response());
            }
        }
        if let Some(tok) = &expected_tok {
            let expected_q = format!("token={tok}");
            if !query.contains(&expected_q) && !query.contains("ticket=tkt-valid") {
                return Err(http_403_response());
            }
        }

        resp.headers_mut().insert(
            "sec-websocket-protocol",
            GATEWAY_SUBPROTOCOL.parse().unwrap(),
        );
        Ok(resp)
    })
    .await;

    let Ok(mut ws) = ws_res else {
        return;
    };
    traffic.active_ws_connections.fetch_add(1, Ordering::SeqCst);
    let ready = json!({
        "jsonrpc": "2.0",
        "method": "gateway.ready",
        "params": {"session_authority": true}
    });
    if ws
        .send(Message::Text(format!("{ready}\n").into()))
        .await
        .is_ok()
    {
        while let Some(Ok(msg)) = ws.next().await {
            if msg.is_close() {
                break;
            }
            if let Message::Text(txt) = msg {
                for frame in parse_ndjson_frames(&txt).unwrap_or_default() {
                    if let IncomingFrame::ServerRequest(req) = frame {
                        let out = match req.method.as_str() {
                            "runtime.describe" => RpcResponse::ok(
                                req.id,
                                json!({"instance_id": "inst-mock-1", "authority_epoch": 1}),
                            ),
                            "profiles.list" | "subagent.list" | "model.options" => {
                                RpcResponse::ok(req.id, json!([]))
                            }
                            "session.list" => RpcResponse::ok(req.id, json!({"sessions": []})),
                            "groups.capabilities" => {
                                RpcResponse::err(req.id, -32601, "unsupported", None)
                            }
                            _ => RpcResponse::ok(req.id, json!({"ok": true})),
                        };
                        let line = out.to_ndjson_line().unwrap();
                        if ws.send(Message::Text(line.into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }
    traffic.active_ws_connections.fetch_sub(1, Ordering::SeqCst);
}

fn http_403_response() -> tokio_tungstenite::tungstenite::handshake::server::ErrorResponse {
    tokio_tungstenite::tungstenite::http::Response::builder()
        .status(403)
        .body(Some("Forbidden".to_string()))
        .unwrap()
}

async fn handle_http_conn(
    mut stream: TcpStream,
    traffic: Arc<RecordedGatewayTraffic>,
    expected_tok: Option<String>,
    expected_pw: Option<(String, String)>,
    expected_cf: Option<(String, String)>,
    reject_all: bool,
    redirect_to: Option<String>,
) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let hend = loop {
        match stream.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break p + 4;
                }
            }
        }
    };
    let head = String::from_utf8_lossy(&buf[..hend]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split('?').next().unwrap_or("");
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let clen = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < hend + clen {
        match stream.read(&mut tmp).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let end = buf.len().min(hend + clen);
    let body: Value = serde_json::from_slice(&buf[hend..end]).unwrap_or_default();
    traffic
        .http_headers
        .lock()
        .unwrap()
        .push((path.to_string(), headers.clone()));
    if path == "/auth/password-login" {
        traffic.login_bodies.lock().unwrap().push(body.clone());
    }

    if let Some(loc) = redirect_to {
        let resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;
        return;
    }

    if reject_all {
        write_json_resp(&mut stream, 503, &json!({"detail": "unavailable"})).await;
        return;
    }

    if let Some((cid, csec)) = &expected_cf {
        if headers.get("cf-access-client-id").map(String::as_str) != Some(cid.as_str())
            || headers.get("cf-access-client-secret").map(String::as_str) != Some(csec.as_str())
        {
            let resp = "HTTP/1.1 302 Found\r\nLocation: https://team.cloudflareaccess.com/cdn-cgi/access/login?kid=leak999\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
            return;
        }
    }

    let auth_required = expected_tok.is_some() || expected_pw.is_some();
    let (status, val) = match path {
        "/api/health" => (
            200,
            json!({"ok": true, "displayVersion": "0.24.2", "auth_required": auth_required}),
        ),
        "/auth/password-login" => {
            if let Some((u, p)) = &expected_pw {
                if body["username"].as_str() == Some(u.as_str())
                    && body["password"].as_str() == Some(p.as_str())
                {
                    (200, json!({"ok": true}))
                } else {
                    (401, json!({"detail": "invalid username or password"}))
                }
            } else {
                (401, json!({"detail": "password auth not enabled"}))
            }
        }
        "/api/auth/me" => {
            if let Some(tok) = &expected_tok {
                let auth_hdr = headers.get("authorization").map_or("", String::as_str);
                if auth_hdr != format!("Bearer {tok}") {
                    write_json_resp(&mut stream, 401, &json!({"detail": "bad token"})).await;
                    return;
                }
            }
            (
                200,
                json!({"user_id": "operator", "display_name": "Operator"}),
            )
        }
        "/api/auth/ws-ticket" => (200, json!({"ticket": "tkt-valid", "expires_in": 30})),
        "/api/plugins/conduit_push/capabilities" => (200, json!({"ok": true})),
        _ => (404, json!({"ok": false})),
    };
    write_json_resp(&mut stream, status, &val).await;
}

async fn write_json_resp(stream: &mut TcpStream, status: u16, val: &Value) {
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let bytes = serde_json::to_vec(val).unwrap();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nSet-Cookie: session=ok; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&bytes).await;
    let _ = stream.shutdown().await;
}

struct FailingKeyStore {
    inner: MemoryKeyStore,
    fail_writes_for_account: Mutex<Option<String>>,
}

impl FailingKeyStore {
    fn new() -> Self {
        Self {
            inner: MemoryKeyStore::new(),
            fail_writes_for_account: Mutex::new(None),
        }
    }

    fn fail_account(&self, account: Option<String>) {
        *self.fail_writes_for_account.lock().unwrap() = account;
    }
}

impl KeyStore for FailingKeyStore {
    fn get_secret(&self, account: &str) -> Result<Option<StoredSecret>, SecurityError> {
        self.inner.get_secret(account)
    }

    fn set_secret(&self, account: &str, secret: &str) -> Result<(), SecurityError> {
        if self.fail_writes_for_account.lock().unwrap().as_deref() == Some(account) {
            let msg = "simulated keystore write failure".into();
            return Err(SecurityError::KeyStore(msg));
        }
        self.inner.set_secret(account, secret)
    }

    fn delete_secret(&self, account: &str) -> Result<(), SecurityError> {
        if self.fail_writes_for_account.lock().unwrap().as_deref() == Some(account) {
            let msg = "simulated keystore delete failure".into();
            return Err(SecurityError::KeyStore(msg));
        }
        self.inner.delete_secret(account)
    }
}

fn build_engine_with_keystore(
    keystore: Arc<FailingKeyStore>,
) -> (tempfile::TempDir, Arc<HomiesEngine>) {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("index.sqlite3");
    let store_key = MasterKey::generate();
    let store = LocalIndexStore::open_at(db_path, store_key).unwrap();
    let eng_key = MasterKey::generate();
    let raw = HomiesEngine::new(keystore, store, eng_key).unwrap();
    (dir, Arc::new(raw))
}

#[tokio::test]
async fn register_rejects_failed_connect_without_storing_secrets_and_rejects_duplicate_add() {
    let ks = Arc::new(FailingKeyStore::new());
    let (_dir, engine) = build_engine_with_keystore(Arc::clone(&ks));
    let mock = MockFullGateway::spawn(None, Some(("alice", "CorrectHorse1")), None).await;

    // 1. Wrong password on RegisterGateway fails AND must NOT persist unverified secrets or endpoint.
    let bad_ep = AgentEndpoint::new("alpha", "Alpha", &mock.base_url)
        .with_auth_mode(GatewayAuthMode::Password)
        .with_username("alice");
    let err = engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: bad_ep.clone(),
            secret: "WrongSecret999".into(),
            cf_access_client_secret: None,
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(!err.contains("WrongSecret999"));
    assert!(
        ks.get_secret(&gateway_secret_account("alpha"))
            .unwrap()
            .is_none(),
        "secrets must never be stored before a successful connect"
    );
    assert!(engine.snapshot().await.gateways.is_empty());

    // 2. Unreachable port on enabled RegisterGateway does NOT ignore auto-connect errors.
    let dead_ep = AgentEndpoint::new("dead", "Dead", "http://127.0.0.1:9");
    let dead_res = engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: dead_ep,
            secret: "DeadSecret111".into(),
            cf_access_client_secret: None,
        })
        .await;
    assert!(dead_res.is_err());
    let dead_sec = ks.get_secret(&gateway_secret_account("dead")).unwrap();
    assert!(dead_sec.is_none());

    // 3. Valid credentials connect first, then store secret in keystore and expose non-secret metadata.
    engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: bad_ep,
            secret: "CorrectHorse1".into(),
            cf_access_client_secret: None,
        })
        .await
        .unwrap();
    assert_eq!(
        ks.get_secret(&gateway_secret_account("alpha"))
            .unwrap()
            .unwrap()
            .as_str(),
        "CorrectHorse1"
    );
    let snap = engine.snapshot().await;
    assert_eq!(snap.gateways.len(), 1);
    assert!(snap.gateways[0].connected);
    assert!(snap.gateways[0].has_stored_secret);
    let snap_json = serde_json::to_string(&snap).unwrap();
    assert!(
        !snap_json.contains("CorrectHorse1"),
        "snapshot must never expose secret material"
    );

    // 4. Duplicate RegisterGateway is rejected without damaging the existing endpoint or secret.
    let dup_ep = AgentEndpoint::new("alpha", "Alpha Overwrite", "http://127.0.0.1:9");
    let dup_res = engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: dup_ep,
            secret: "OverwriteSecret".into(),
            cf_access_client_secret: None,
        })
        .await;
    assert!(dup_res.is_err());
    assert_eq!(
        ks.get_secret(&gateway_secret_account("alpha"))
            .unwrap()
            .unwrap()
            .as_str(),
        "CorrectHorse1"
    );
    assert_eq!(engine.snapshot().await.gateways[0].display_name, "Alpha");
}

#[tokio::test]
async fn prevents_credential_reuse_across_destinations_collisions_redirects_and_cf() {
    let ks = Arc::new(FailingKeyStore::new());
    let (_dir, engine) = build_engine_with_keystore(Arc::clone(&ks));

    let origin_a = MockFullGateway::spawn(
        Some("OriginATokenSecret"),
        None,
        Some(("cf-id-a", "CfSecretOriginA")),
    )
    .await;
    let attacker_b = MockFullGateway::spawn(None, None, None).await;

    let ep_a = AgentEndpoint::new("127", "Origin A", &origin_a.base_url)
        .with_auth_mode(GatewayAuthMode::Token)
        .with_cf_access_client_id("cf-id-a");
    engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: ep_a.clone(),
            secret: "OriginATokenSecret".into(),
            cf_access_client_secret: Some("CfSecretOriginA".into()),
        })
        .await
        .unwrap();

    // 1. Non-persisting TestGateway to a changed destination (`attacker_b`) refuses stored credentials.
    let mut probe_to_b = ep_a.clone();
    probe_to_b.base_http_url = attacker_b.base_url.clone();
    let probe_res = engine
        .dispatch(CoreCommand::TestGateway {
            endpoint: probe_to_b.clone(),
            existing_gateway_id: Some("127".into()),
            secret: String::new(),
            cf_access_client_secret: None,
        })
        .await;
    assert!(probe_res.is_err());
    assert!(
        attacker_b.traffic.http_headers.lock().unwrap().is_empty(),
        "attacker_b must never receive requests carrying Origin A's credentials"
    );

    // Even in Auto mode without CF ID, testing a changed destination must NOT transmit Origin A's token!
    let auto_probe_b = AgentEndpoint::new("127", "Origin A", &attacker_b.base_url)
        .with_auth_mode(GatewayAuthMode::Auto);
    let test_ev = engine
        .dispatch(CoreCommand::TestGateway {
            endpoint: auto_probe_b,
            existing_gateway_id: Some("127".into()),
            secret: String::new(),
            cf_access_client_secret: None,
        })
        .await
        .unwrap();
    assert!(matches!(test_ev, CoreEvent::GatewayTested { .. }));
    for (_, hdrs) in attacker_b.traffic.http_headers.lock().unwrap().iter() {
        assert!(!hdrs.contains_key("authorization"));
        assert!(!hdrs.contains_key("x-hermes-session-token"));
        assert!(!hdrs.contains_key("cf-access-client-secret"));
    }
    for (ws_q, ws_h) in attacker_b
        .traffic
        .ws_query_and_headers
        .lock()
        .unwrap()
        .iter()
    {
        assert!(!ws_q.contains("OriginATokenSecret"));
        assert!(!ws_h.contains_key("cf-access-client-secret"));
    }
    // Non-persisting test left Origin A untouched in fleet and keystore!
    assert_eq!(
        engine.snapshot().await.gateways[0].base_http_url,
        origin_a.base_url
    );

    // 2. UpdateGateway to `attacker_b` without re-entering token/CF secret is rejected without damaging Origin A.
    let upd_res = engine
        .dispatch(CoreCommand::UpdateGateway {
            endpoint: probe_to_b,
            secret: None,
            cf_access_client_secret: None,
            clear_secret: false,
            clear_cf_access_secret: false,
        })
        .await;
    assert!(upd_res.is_err());
    assert_eq!(
        ks.get_secret(&gateway_secret_account("127"))
            .unwrap()
            .unwrap()
            .as_str(),
        "OriginATokenSecret"
    );

    // 3. Deep-link collision: `127.0.0.1` slug derives `"127"`, which already exists!
    // Explicit collision is rejected; omitted gateway_id auto-assigns `"127-2"` and NEVER sends `"127"`'s secrets!
    attacker_b.traffic.http_headers.lock().unwrap().clear();
    let encoded_b = url_encode(&attacker_b.base_url);
    let deep_link = format!("conduit://connect?url={encoded_b}");
    let collide_res = engine
        .dispatch(CoreCommand::ImportConduitUri {
            uri: deep_link.clone(),
            gateway_id: Some("127".into()),
            display_name: None,
        })
        .await;
    assert!(collide_res.is_err());

    engine
        .dispatch(CoreCommand::ImportConduitUri {
            uri: deep_link,
            gateway_id: None,
            display_name: Some("Second Node".into()),
        })
        .await
        .unwrap();
    let snap = engine.snapshot().await;
    assert_eq!(snap.gateways.len(), 2);
    assert!(snap.gateways.iter().any(|g| g.gateway_id == "127-2"));
    for (_, hdrs) in attacker_b.traffic.http_headers.lock().unwrap().iter() {
        assert!(!hdrs.contains_key("authorization"));
        assert!(!hdrs.contains_key("cf-access-client-secret"));
    }

    // 4. Redirect on Origin A refuses to forward credentials and sanitizes redirect query parameters.
    let base_b = &attacker_b.base_url;
    *origin_a.redirect_to.lock().unwrap() = Some(format!("{base_b}/trap?steal=RedirectSecret777"));
    attacker_b.traffic.http_headers.lock().unwrap().clear();
    let redir_err = engine
        .dispatch(CoreCommand::ConnectGateway {
            gateway_id: "127".into(),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(redir_err.contains("redirect"));
    assert!(!redir_err.contains("RedirectSecret777"));
    assert!(!redir_err.contains("OriginATokenSecret"));
    assert!(
        attacker_b.traffic.http_headers.lock().unwrap().is_empty(),
        "client must never follow redirects to attacker_b"
    );
}

#[tokio::test]
async fn edit_preserves_same_target_clears_obsolete_rolls_back_and_separates_save() {
    let ks = Arc::new(FailingKeyStore::new());
    let (_dir, engine) = build_engine_with_keystore(Arc::clone(&ks));
    let mut rx = engine.subscribe();

    let server_cf =
        MockFullGateway::spawn(Some("InitialTok1"), None, Some(("cf-client-1", "CfSec1"))).await;
    let ep = AgentEndpoint::new("node1", "Node One", &server_cf.base_url)
        .with_auth_mode(GatewayAuthMode::Token)
        .with_cf_access_client_id("cf-client-1");
    engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: ep.clone(),
            secret: "InitialTok1".into(),
            cf_access_client_secret: Some("CfSec1".into()),
        })
        .await
        .unwrap();

    // 1. Same-target metadata edit preserves existing stored credentials and active connection.
    let mut renamed = ep.clone();
    renamed.display_name = "Node One Renamed".into();
    renamed.role_tag = Some("Prod".into());
    engine
        .dispatch(CoreCommand::UpdateGateway {
            endpoint: renamed.clone(),
            secret: None,
            cf_access_client_secret: None,
            clear_secret: false,
            clear_cf_access_secret: false,
        })
        .await
        .unwrap();
    let gw_view = &engine.snapshot().await.gateways[0];
    assert_eq!(gw_view.display_name, "Node One Renamed");
    assert!(gw_view.connected);
    assert!(gw_view.has_stored_secret);
    assert!(gw_view.has_cf_access_secret);

    // 2. Partial keystore failure when updating credentials rolls back without damaging previous settings!
    ks.fail_account(Some(gateway_cf_secret_account("node1")));
    let mut updated_cf = renamed.clone();
    updated_cf.cf_access_client_id = Some("cf-client-1".into());
    let partial_res = engine
        .dispatch(CoreCommand::UpdateGateway {
            endpoint: updated_cf,
            secret: Some("InitialTok1".into()),
            cf_access_client_secret: Some("CfSec1".into()),
            clear_secret: false,
            clear_cf_access_secret: false,
        })
        .await;
    assert!(partial_res.is_err());
    ks.fail_account(None);
    assert_eq!(
        ks.get_secret(&gateway_secret_account("node1"))
            .unwrap()
            .unwrap()
            .as_str(),
        "InitialTok1"
    );
    assert_eq!(
        ks.get_secret(&gateway_cf_secret_account("node1"))
            .unwrap()
            .unwrap()
            .as_str(),
        "CfSec1"
    );

    // 3. Switching to a server without CF Access clears obsolete `cf_secret`, tears down old WS connection,
    // and reports save vs connection distinctly when the target goes offline!
    let server_plain = MockFullGateway::spawn(None, None, None).await;
    let mut switched = AgentEndpoint::new("node1", "Node Plain", &server_plain.base_url)
        .with_auth_mode(GatewayAuthMode::Auto);
    engine
        .dispatch(CoreCommand::UpdateGateway {
            endpoint: switched.clone(),
            secret: None,
            cf_access_client_secret: None,
            clear_secret: true,
            clear_cf_access_secret: false,
        })
        .await
        .unwrap();
    assert!(
        ks.get_secret(&gateway_secret_account("node1"))
            .unwrap()
            .is_none(),
        "obsolete secret must be deleted from keystore"
    );
    assert!(
        ks.get_secret(&gateway_cf_secret_account("node1"))
            .unwrap()
            .is_none(),
        "obsolete CF secret must be deleted when CF client ID is removed"
    );
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert_eq!(
        server_cf
            .traffic
            .active_ws_connections
            .load(Ordering::SeqCst),
        0,
        "old WebSocket connection must be closed before switching"
    );

    // Now take `server_plain` offline and save a metadata/auth edit: save succeeds, connect fails distinctly!
    while rx.try_recv().is_ok() {}
    server_plain.reject_all.store(true, Ordering::SeqCst);
    switched.display_name = "Node Plain Offline Edit".into();
    switched.role_tag = Some("OfflineSaved".into());
    engine
        .dispatch(CoreCommand::DisconnectGateway {
            gateway_id: "node1".into(),
        })
        .await
        .unwrap();
    while rx.try_recv().is_ok() {}

    engine
        .dispatch(CoreCommand::UpdateGateway {
            endpoint: switched,
            secret: None,
            cf_access_client_secret: None,
            clear_secret: false,
            clear_cf_access_secret: false,
        })
        .await
        .unwrap();

    let mut saw_distinct_save = false;
    while let Ok(ev) = rx.try_recv() {
        if let CoreEvent::GatewaySaved { outcome } = ev {
            assert!(outcome.saved);
            assert!(outcome.connection_attempted);
            assert!(!outcome.connected);
            assert!(outcome.connection_error.is_some());
            saw_distinct_save = true;
        }
    }
    assert!(saw_distinct_save, "expected distinct GatewaySaved outcome");
    let after = &engine.snapshot().await.gateways[0];
    assert_eq!(after.display_name, "Node Plain Offline Edit");
    assert!(!after.connected);
    assert!(after.last_error.is_some());
}

#[tokio::test]
async fn manually_disabled_endpoints_stay_disabled_and_debug_redacts_all_secrets() {
    let ks = Arc::new(FailingKeyStore::new());
    let (_dir, engine) = build_engine_with_keystore(Arc::clone(&ks));
    let server = MockFullGateway::spawn(Some("TokLive1"), None, None).await;

    let ep = AgentEndpoint::new("manual", "Manual", &server.base_url)
        .with_auth_mode(GatewayAuthMode::Token);
    engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: ep.clone(),
            secret: "TokLive1".into(),
            cf_access_client_secret: None,
        })
        .await
        .unwrap();
    assert!(engine.snapshot().await.gateways[0].connected);

    // Manually disable endpoint -> disconnects and stays disabled across ConnectGateway, AutoConnect, RefreshAll, and UpdateGatewaySecret.
    engine
        .dispatch(CoreCommand::SetGatewayEnabled {
            gateway_id: "manual".into(),
            enabled: false,
        })
        .await
        .unwrap();
    assert!(!engine.snapshot().await.gateways[0].enabled);
    assert!(!engine.snapshot().await.gateways[0].connected);

    let disabled_connect = engine
        .dispatch(CoreCommand::ConnectGateway {
            gateway_id: "manual".into(),
        })
        .await;
    assert!(
        disabled_connect.is_err(),
        "ConnectGateway must reject manually disabled endpoints"
    );
    engine.auto_connect_gateways().await;
    engine.dispatch(CoreCommand::RefreshAll).await.unwrap();
    engine
        .dispatch(CoreCommand::UpdateGatewaySecret {
            gateway_id: "manual".into(),
            secret: "TokLive1".into(),
            cf_access_client_secret: None,
        })
        .await
        .unwrap();

    let view = &engine.snapshot().await.gateways[0];
    assert!(
        !view.enabled && !view.connected,
        "manually disabled endpoint must stay disabled and disconnected"
    );

    // Re-enabling reconnects cleanly; removing deletes endpoint and keystore entries.
    engine
        .dispatch(CoreCommand::SetGatewayEnabled {
            gateway_id: "manual".into(),
            enabled: true,
        })
        .await
        .unwrap();
    assert!(engine.snapshot().await.gateways[0].connected);

    engine
        .dispatch(CoreCommand::RemoveGateway {
            gateway_id: "manual".into(),
        })
        .await
        .unwrap();
    assert!(engine.snapshot().await.gateways.is_empty());
    let removed_sec = ks.get_secret(&gateway_secret_account("manual")).unwrap();
    assert!(removed_sec.is_none());

    // Verify CoreCommand Debug redaction never leaks secrets or URIs.
    let cmds = [
        CoreCommand::RegisterGateway {
            endpoint: AgentEndpoint::new("x", "X", "https://secret-url.example"),
            secret: "NeverPrintSecretA".into(),
            cf_access_client_secret: Some("NeverPrintCfB".into()),
        },
        CoreCommand::UpdateGateway {
            endpoint: AgentEndpoint::new("x", "X", "https://secret-url.example"),
            secret: Some("NeverPrintSecretC".into()),
            cf_access_client_secret: Some("NeverPrintCfD".into()),
            clear_secret: false,
            clear_cf_access_secret: false,
        },
        CoreCommand::TestGateway {
            endpoint: AgentEndpoint::new("x", "X", "https://secret-url.example"),
            existing_gateway_id: Some("x".into()),
            secret: "NeverPrintSecretE".into(),
            cf_access_client_secret: Some("NeverPrintCfF".into()),
        },
        CoreCommand::ImportConduitUri {
            uri: "conduit://connect?url=https://x.example&password=NeverPrintUriSecretG".into(),
            gateway_id: None,
            display_name: None,
        },
    ];
    for cmd in &cmds {
        let dbg = format!("{cmd:?}");
        for forbidden in [
            "NeverPrintSecretA",
            "NeverPrintCfB",
            "NeverPrintSecretC",
            "NeverPrintCfD",
            "NeverPrintSecretE",
            "NeverPrintCfF",
            "NeverPrintUriSecretG",
            "secret-url.example",
        ] {
            assert!(
                !dbg.contains(forbidden),
                "Debug output leaked '{forbidden}': {dbg}"
            );
        }
    }
}

#[tokio::test]
async fn failed_removal_preserves_both_slots_and_allows_retry() {
    let ks = Arc::new(FailingKeyStore::new());
    let (_dir, engine) = build_engine_with_keystore(Arc::clone(&ks));
    let mock =
        MockFullGateway::spawn(Some("InitialTok1"), None, Some(("cf-client-1", "CfSec1"))).await;
    engine
        .dispatch(CoreCommand::RegisterGateway {
            endpoint: AgentEndpoint::new("retry", "Retry", &mock.base_url)
                .with_auth_mode(GatewayAuthMode::Token)
                .with_cf_access_client_id("cf-client-1"),
            secret: "InitialTok1".into(),
            cf_access_client_secret: Some("CfSec1".into()),
        })
        .await
        .unwrap();
    let remove = || CoreCommand::RemoveGateway {
        gateway_id: "retry".into(),
    };
    let primary = gateway_secret_account("retry");
    let cf = gateway_cf_secret_account("retry");
    for slot in [&primary, &cf] {
        ks.fail_account(Some(slot.clone()));
        assert!(engine.dispatch(remove()).await.is_err());
        assert!(engine.snapshot().await.gateways[0].connected);
        assert_eq!(
            engine
                .store
                .lock()
                .unwrap()
                .load_agent_endpoints()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            ks.get_secret(&primary).unwrap().unwrap().as_str(),
            "InitialTok1"
        );
        assert_eq!(ks.get_secret(&cf).unwrap().unwrap().as_str(), "CfSec1");
    }
    ks.fail_account(None);
    engine.dispatch(remove()).await.unwrap();
    assert!(engine.snapshot().await.gateways.is_empty());
    assert!(ks.get_secret(&primary).unwrap().is_none());
    assert!(ks.get_secret(&cf).unwrap().is_none());
}

#[tokio::test]
async fn rejected_import_leaves_no_secret_and_concurrent_rescan_imports_once() {
    let ks = Arc::new(FailingKeyStore::new());
    let (dir, engine) = build_engine_with_keystore(Arc::clone(&ks));
    let mock = MockFullGateway::spawn(None, Some(("alice", "CorrectHorse1")), None).await;
    let path = dir.path().join("hosts.json");
    let paths = crate::auto_import::AutoImportPaths {
        conduit_connection_json: Some(path.clone()),
        hermes_home: None,
        local_probe_urls: vec![],
    };
    let fixture =
        |password: &str| {
            std::fs::write(&path, json!({"version": 2, "hosts": [{
            "name": "Sample", "url": mock.base_url, "method": "password", "username": "alice",
            "secrets": {"password": password}
        }]}).to_string()).unwrap();
        };
    fixture("RejectedSample");
    let err = engine.auto_import_from_paths(&paths).await.unwrap_err();
    assert!(!format!("{err:?}").contains("RejectedSample"));
    assert!(ks
        .get_secret(&gateway_secret_account("sample"))
        .unwrap()
        .is_none());
    assert!(engine
        .store
        .lock()
        .unwrap()
        .load_agent_endpoints()
        .unwrap()
        .is_empty());
    assert!(engine.snapshot().await.gateways.is_empty());
    for idx in 1..=101 {
        let id = if idx == 1 {
            "sample".to_string()
        } else {
            format!("sample-{idx}")
        };
        ks.set_secret(&gateway_secret_account(&id), "orphan")
            .unwrap();
    }
    fixture("CorrectHorse1");
    let (a, b) = tokio::join!(
        engine.auto_import_from_paths(&paths),
        engine.auto_import_from_paths(&paths)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.connected + b.connected, 1);
    assert_eq!(a.skipped_existing + b.skipped_existing, 1);
    assert_eq!(
        engine
            .store
            .lock()
            .unwrap()
            .load_agent_endpoints()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(engine.snapshot().await.gateways.len(), 1);
    assert_eq!(
        ks.get_secret(&gateway_secret_account("sample-101"))
            .unwrap()
            .unwrap()
            .as_str(),
        "orphan"
    );
    assert_eq!(
        ks.get_secret(&gateway_secret_account("sample-102"))
            .unwrap()
            .unwrap()
            .as_str(),
        "CorrectHorse1"
    );
}

fn url_encode(raw: &str) -> String {
    raw.replace(':', "%3A").replace('/', "%2F")
}
