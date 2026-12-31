//! Security and regression tests for `homies-hermes` endpoint URL validation,
//! deep-link parsing redaction, Cloudflare Access header pairing, and redirect blocking.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::auth::{GatewayCredentials, GatewayHttpClient, WsAuth};
use crate::client::GatewayClient;
use crate::endpoint_url::{
    canonical_endpoint_destination, parse_conduit_connect_uri_with_mode, redact_sensitive_error,
    validate_base_http_url,
};
use crate::error::HermesError;
use crate::registry::{parse_conduit_connect_uri, AgentEndpoint, FleetRegistry, GatewayAuthMode};

#[test]
fn base_url_rejects_embedded_credentials_query_and_fragments_without_echoing_input() {
    let cases = [
        "https://admin:superSecretPass99@node.example.com",
        "http://user@127.0.0.1:9120",
        "https://@node.example.com",
        "https://node.example.com?token=TopSecretToken42",
        "https://node.example.com/api?key=TopSecretToken42",
        "https://node.example.com?#TopSecretFrag",
        "https://node.example.com#TopSecretFrag",
        "http://bad host with spaces/secret-token-xyz",
    ];

    for raw in cases {
        let err = validate_base_http_url(raw).unwrap_err().to_string();
        assert!(
            !err.contains("superSecretPass99")
                && !err.contains("TopSecretToken42")
                && !err.contains("TopSecretFrag")
                && !err.contains("secret-token-xyz")
                && !err.contains(raw),
            "validation error leaked raw input or secret: {err}"
        );
    }

    let ep_bad = AgentEndpoint::new("gw", "GW", "https://node.example.com?foo=bar");
    assert!(ep_bad.validate().is_err());

    let ep_ok = AgentEndpoint::new("gw", "GW", "https://node.example.com/subpath/");
    assert!(ep_ok.validate().is_ok());
}

#[test]
fn canonical_destination_normalizes_ports_and_trailing_slashes_while_distinguishing_targets() {
    assert_eq!(
        canonical_endpoint_destination("https://NODE.EXAMPLE.COM/").unwrap(),
        canonical_endpoint_destination("https://node.example.com:443").unwrap()
    );
    assert_ne!(
        canonical_endpoint_destination("https://node.example.com").unwrap(),
        canonical_endpoint_destination("http://node.example.com").unwrap()
    );
    assert_ne!(
        canonical_endpoint_destination("https://node.example.com").unwrap(),
        canonical_endpoint_destination("https://node.example.com:8443").unwrap()
    );
    assert_ne!(
        canonical_endpoint_destination("https://node.example.com/a").unwrap(),
        canonical_endpoint_destination("https://node.example.com/b").unwrap()
    );
}

#[test]
fn parse_conduit_connect_uri_never_echoes_raw_uri_or_secret_on_failure() {
    let secret = "UltraSecretConduitPass777";
    let bad_uris = [
        format!("conduit://connect?url=http://bad host&password={secret}"),
        format!("not a valid url at all {secret}"),
        format!("https://evil.example/connect?password={secret}"),
        format!("conduit://user:{secret}@connect?url=https://node.example"),
        format!("conduit://connect/extra?url=https://node.example&password={secret}"),
        format!("conduit://connect?url=https://u:{secret}@node.example"),
        format!("conduit://connect?url=https://node.example%3Ftoken%3D{secret}&password={secret}"),
        format!("conduit://connect?password={secret}"),
    ];

    for uri in &bad_uris {
        let err = parse_conduit_connect_uri(uri).unwrap_err().to_string();
        assert!(
            !err.contains(secret) && !err.contains(uri.as_str()),
            "parse_conduit_connect_uri leaked secret or raw URI: {err}"
        );
    }

    let (parsed_pw, mode_pw) = parse_conduit_connect_uri_with_mode(
        "conduit://connect?url=https%3A%2F%2Fnode.example&username=alice&password=pw1",
    )
    .unwrap();
    assert_eq!(parsed_pw.base_http_url, "https://node.example");
    assert_eq!(parsed_pw.username.as_deref(), Some("alice"));
    assert_eq!(parsed_pw.password.as_deref(), Some("pw1"));
    assert_eq!(mode_pw, Some(GatewayAuthMode::Password));
    assert!(
        !format!("{parsed_pw:?}").contains("pw1"),
        "Debug impl must redact password"
    );

    let (parsed_tok, mode_tok) = parse_conduit_connect_uri_with_mode(
        "conduit://connect?url=https%3A%2F%2Fnode.example&token=tok-xyz",
    )
    .unwrap();
    assert_eq!(parsed_tok.password.as_deref(), Some("tok-xyz"));
    assert_eq!(mode_tok, Some(GatewayAuthMode::Token));
}

#[test]
fn fleet_registry_add_rejects_duplicates_while_update_requires_existing() {
    let mut reg = FleetRegistry::new();
    let ep1 = AgentEndpoint::new("atlas", "ATLAS", "http://127.0.0.1:9120");
    reg.add(ep1.clone()).unwrap();
    assert!(reg.add(ep1).is_err());

    let missing = AgentEndpoint::new("unknown", "Unknown", "http://127.0.0.1:9121");
    assert!(reg.update(missing).is_err());
}

#[test]
fn cloudflare_access_requires_both_client_id_and_secret() {
    let ep_with_id = AgentEndpoint::new("cf", "CF", "https://node.example.com")
        .with_cf_access_client_id("cf-id-1.access");
    let missing_sec = GatewayHttpClient::new(ep_with_id.clone(), GatewayCredentials::default());
    assert!(missing_sec.is_err());

    let ep_without_id = AgentEndpoint::new("cf", "CF", "https://node.example.com");
    let creds_orphan = GatewayCredentials {
        cf_access_client_secret: Some("orphan-cf-secret".into()),
        ..Default::default()
    };
    let missing_id = GatewayHttpClient::new(ep_without_id, creds_orphan);
    assert!(missing_id.is_err());

    let creds_paired = GatewayCredentials {
        cf_access_client_id: Some("cf-id-1.access".into()),
        cf_access_client_secret: Some("paired-cf-secret".into()),
        ..Default::default()
    };
    let ok_client = GatewayHttpClient::new(ep_with_id, creds_paired);
    assert!(ok_client.is_ok());
}

#[tokio::test]
async fn http_and_ws_refuse_redirects_detect_cloudflare_access_and_redact_tokens() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        let mut turn = 0usize;
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).await;
            let resp = if turn == 0 {
                "HTTP/1.1 302 Found\r\nLocation: https://team.cloudflareaccess.com/cdn-cgi/access/login?kid=secret-kid-999\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: https://other.example.com/steal?leak=SensitiveRedirectQuery888\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            };
            turn += 1;
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });

    let ep = AgentEndpoint::new("redir", "Redir", format!("http://{addr}"));
    let mut http = GatewayHttpClient::new(
        ep.clone(),
        GatewayCredentials {
            secret: "BearerSecretToken555".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // 1. Cloudflare Access redirect is classified as AuthFailed without echoing redirect query params.
    let err_cf = http.authenticate_and_mint_ws_auth().await.unwrap_err();
    assert!(matches!(err_cf, HermesError::AuthFailed { .. }));
    let msg_cf = err_cf.to_string();
    assert!(msg_cf.contains("Cloudflare Access"));
    assert!(!msg_cf.contains("secret-kid-999"));
    assert!(!msg_cf.contains("BearerSecretToken555"));

    // 2. WebSocket upgrade redirect is refused without leaking WS query token or redirect query params.
    let ws_client = GatewayClient::new().unwrap();
    let err_ws = ws_client
        .connect_with_http(&http, &WsAuth::Token("WsQuerySecret999".into()))
        .await
        .unwrap_err();
    let msg_ws = err_ws.to_string();
    assert!(msg_ws.contains("redirect"));
    assert!(!msg_ws.contains("WsQuerySecret999"));
    assert!(!msg_ws.contains("SensitiveRedirectQuery888"));

    // 3. Transport error redactor scrubs query tokens, tickets, and conduit:// deep links.
    let scrubbed = redact_sensitive_error(
        "failed connecting ws://127.0.0.1:9/api/ws?token=RawTok1&ticket=RawTkt2 via conduit://connect?password=Pw3 and hermes-gateway-ticket.SubTkt4",
        &[],
    );
    assert!(!scrubbed.contains("RawTok1"));
    assert!(!scrubbed.contains("RawTkt2"));
    assert!(!scrubbed.contains("Pw3"));
    assert!(!scrubbed.contains("SubTkt4"));
}
