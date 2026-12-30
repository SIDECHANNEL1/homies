//! HTTP socket-ticket minter and hardened HTTP transport builders for Hermes gateways.

use std::fmt;
use std::sync::Once;
use std::time::Duration;

use reqwest::header::ACCEPT;
use reqwest::RequestBuilder;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::http::HeaderMap as WsHeaderMap;

use crate::endpoint_url::{
    is_cloudflare_access_redirect, redact_sensitive_error, sanitized_redirect_origin,
    validate_base_http_url,
};
use crate::error::{HermesError, Result};
use crate::registry::AgentEndpoint;

/// Session authentication header for loopback / ungated Hermes gateways.
pub const SESSION_TOKEN_HEADER: &str = "X-Hermes-Session-Token";

/// Conduit client identification headers sent on HTTP and WebSocket requests.
pub const CONDUIT_CLIENT_HEADER: &str = "X-Conduit-Client";
pub const CONDUIT_PLATFORM_HEADER: &str = "X-Conduit-Platform";
pub const CONDUIT_CLIENT_VALUE: &str = "conduit";
pub const CONDUIT_PLATFORM_VALUE: &str = "desktop";

const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_ERROR_BODY_BYTES: usize = 4096;

static RUSTLS_INIT: Once = Once::new();

/// Response payload returned by `POST /api/auth/ws-ticket`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketResponse {
    pub ticket: String,
    #[serde(
        default,
        alias = "ttl_seconds",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_in: Option<u64>,
}

impl fmt::Debug for TicketResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TicketResponse")
            .field("ticket", &"[REDACTED]")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// Idempotently install the `ring` crypto provider for `rustls` before any TLS call.
pub fn ensure_rustls_provider() {
    RUSTLS_INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Construct a hardened `reqwest::Client` without cookie storage.
pub fn build_http_client() -> Result<reqwest::Client> {
    build_http_client_internal(false)
}

/// Construct a hardened `reqwest::Client` with an isolated in-memory cookie jar.
pub fn build_cookie_http_client() -> Result<reqwest::Client> {
    build_http_client_internal(true)
}

fn build_http_client_internal(cookie_store: bool) -> Result<reqwest::Client> {
    ensure_rustls_provider();
    let mut builder = reqwest::Client::builder()
        .timeout(DEFAULT_HTTP_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if cookie_store {
        builder = builder.cookie_store(true);
    }
    builder
        .build()
        .map_err(|err| HermesError::WebSocket(format!("failed to initialize HTTP client: {err}")))
}

/// Mint a single-use WebSocket ticket using an already-authenticated HTTP client or session token.
pub async fn mint_gateway_ticket(
    http: &reqwest::Client,
    endpoint: &AgentEndpoint,
    session_token: &str,
) -> Result<TicketResponse> {
    ensure_rustls_provider();
    let url = endpoint.ticket_url()?;
    let mut req = http
        .post(url)
        .header(ACCEPT, "application/json")
        .header(CONDUIT_CLIENT_HEADER, CONDUIT_CLIENT_VALUE)
        .header(CONDUIT_PLATFORM_HEADER, CONDUIT_PLATFORM_VALUE);

    let token = session_token.trim();
    if !token.is_empty() {
        req = req.header(SESSION_TOKEN_HEADER, token);
    }

    let response = req.send().await.map_err(|err| {
        if err.is_timeout() {
            HermesError::Timeout
        } else {
            let clean = redact_sensitive_error(&err.to_string(), &[token]);
            HermesError::WebSocket(format!("ticket mint request failed: {clean}"))
        }
    })?;

    let status = response.status();
    if status.is_redirection() {
        let loc = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok());
        return Err(classify_http_redirect(status.as_u16(), loc));
    }
    if !status.is_success() {
        return Err(HermesError::TicketMintFailed {
            status: status.as_u16(),
            body: "Ticket request rejected".to_string(),
        });
    }
    let body_bytes = response
        .bytes()
        .await
        .map_err(|_| HermesError::Protocol("failed to read ticket response body".to_string()))?;
    let parsed: TicketResponse = serde_json::from_slice(&body_bytes)
        .map_err(|_| HermesError::Protocol("invalid ticket response JSON".to_string()))?;
    let ticket = parsed.ticket.trim().to_string();
    if ticket.is_empty() {
        return Err(HermesError::Protocol(
            "ticket response contained an empty ticket".to_string(),
        ));
    }

    Ok(TicketResponse {
        ticket,
        expires_in: parsed.expires_in,
    })
}

/// Response payload returned by `GET /api/health`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct HealthProbeStatus {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub auth_required: bool,
}

/// Probe `<base_http_url>/api/health` with a short timeout (1.5s) to detect live gateways.
pub async fn probe_gateway_health(base_http_url: &str) -> Result<HealthProbeStatus> {
    ensure_rustls_provider();
    let base = validate_base_http_url(base_http_url)?;
    let trimmed = base.as_str().trim_end_matches('/');
    let url = format!("{trimmed}/api/health");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1500))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| {
            HermesError::WebSocket(format!("failed to initialize probe client: {err}"))
        })?;
    let req = client
        .get(&url)
        .header(ACCEPT, "application/json")
        .header(CONDUIT_CLIENT_HEADER, CONDUIT_CLIENT_VALUE)
        .header(CONDUIT_PLATFORM_HEADER, CONDUIT_PLATFORM_VALUE);
    execute_json(req, "/api/health").await
}

pub(crate) async fn execute_json<T: DeserializeOwned>(
    req: RequestBuilder,
    path: &str,
) -> Result<T> {
    let resp = req.send().await.map_err(|err| {
        if err.is_timeout() {
            HermesError::Timeout
        } else {
            let clean = redact_sensitive_error(&err.to_string(), &[]);
            HermesError::WebSocket(format!("HTTP request to {path} failed: {clean}"))
        }
    })?;

    let status = resp.status();
    if status.is_redirection() {
        let loc = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok());
        return Err(classify_http_redirect(status.as_u16(), loc));
    }
    let has_cf_domain = resp.headers().contains_key("cf-access-domain");
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = resp.bytes().await.map_err(|err| {
        HermesError::Protocol(format!("failed to read response body from {path}: {err}"))
    })?;

    if !status.is_success() {
        let truncated = if bytes.len() > MAX_ERROR_BODY_BYTES {
            &bytes[..MAX_ERROR_BODY_BYTES]
        } else {
            &bytes[..]
        };
        let raw_body = String::from_utf8_lossy(truncated);
        if matches!(status.as_u16(), 401 | 403)
            && (has_cf_domain
                || raw_body.contains("cloudflareaccess.com")
                || raw_body.contains("CF-Access"))
        {
            let body = "Cloudflare Access rejected request; verify CF-Access headers".to_string();
            return Err(HermesError::AuthFailed {
                status: status.as_u16(),
                body,
            });
        }
        return Err(HermesError::HttpStatus {
            status: status.as_u16(),
            path: path.to_string(),
            body: if path.starts_with("/api/auth/") {
                "Authentication request rejected".to_string()
            } else {
                redact_sensitive_error(&raw_body, &[])
            },
        });
    }

    if content_type.contains("text/html") {
        let snippet = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
        if has_cf_domain
            || snippet.contains("cloudflareaccess.com")
            || snippet.contains("/cdn-cgi/access/login")
        {
            let body =
                "Cloudflare Access login wall returned; verify CF-Access headers".to_string();
            return Err(HermesError::AuthFailed { status: 401, body });
        }
    }

    serde_json::from_slice(&bytes).map_err(|err| {
        if path.starts_with("/api/auth/") {
            HermesError::Protocol(format!("invalid JSON response from {path}"))
        } else {
            HermesError::Protocol(format!("invalid JSON response from {path}: {err}"))
        }
    })
}

pub(crate) fn classify_http_redirect(status: u16, location: Option<&str>) -> HermesError {
    if is_cloudflare_access_redirect(location) {
        return HermesError::AuthFailed {
            status,
            body: "Cloudflare Access blocked request; verify CF-Access headers".to_string(),
        };
    }
    let hint = sanitized_redirect_origin(location)
        .map(|origin| format!(" to {origin}"))
        .unwrap_or_default();
    HermesError::InvalidEndpoint(format!(
        "gateway returned HTTP {status} redirect{hint}; update Base URL directly"
    ))
}

pub(crate) fn classify_ws_connect_error(err: tokio_tungstenite::tungstenite::Error) -> HermesError {
    if let tokio_tungstenite::tungstenite::Error::Http(resp) = &err {
        let status = resp.status();
        if status.is_redirection() {
            let loc = resp.headers().get("location").and_then(|v| v.to_str().ok());
            return classify_http_redirect(status.as_u16(), loc);
        }
        if matches!(status.as_u16(), 401 | 403) {
            let is_cf = resp.headers().contains_key("cf-access-domain");
            let body = if is_cf {
                "Cloudflare Access rejected WebSocket upgrade; verify CF-Access headers"
            } else {
                "WebSocket upgrade rejected by gateway authentication"
            };
            return HermesError::AuthFailed {
                status: status.as_u16(),
                body: body.to_string(),
            };
        }
    }
    HermesError::WebSocket(redact_sensitive_error(&err.to_string(), &[]))
}

pub(crate) fn insert_ws_header(headers: &mut WsHeaderMap, name: &str, value: &str) {
    if let (Ok(hdr_name), Ok(hdr_val)) = (
        HeaderName::from_bytes(name.trim().as_bytes()),
        HeaderValue::from_str(value.trim()),
    ) {
        headers.insert(hdr_name, hdr_val);
    }
}
