//! Per-gateway authenticated HTTP client supporting Basic password login,
//! bearer/session tokens, Cloudflare Access headers, and Conduit plugin calls.

use std::collections::BTreeMap;
use std::fmt;

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_tungstenite::tungstenite::http::HeaderMap as WsHeaderMap;
use url::Url;

use crate::error::{HermesError, Result};
use crate::registry::{AgentEndpoint, GatewayAuthMode};
use crate::ticket::{
    build_cookie_http_client, ensure_rustls_provider, execute_json, insert_ws_header,
    TicketResponse, CONDUIT_CLIENT_HEADER, CONDUIT_CLIENT_VALUE, CONDUIT_PLATFORM_HEADER,
    CONDUIT_PLATFORM_VALUE, SESSION_TOKEN_HEADER,
};

/// Sensitive gateway credentials held only in memory / OS keystore.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct GatewayCredentials {
    pub username: Option<String>,
    pub secret: String,
    pub cf_access_client_id: Option<String>,
    pub cf_access_client_secret: Option<String>,
    pub extra_headers: BTreeMap<String, String>,
}

impl fmt::Debug for GatewayCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayCredentials")
            .field("username", &self.username)
            .field(
                "secret",
                &if self.secret.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("cf_access_client_id", &self.cf_access_client_id)
            .field(
                "cf_access_client_secret",
                &self.cf_access_client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("extra_headers_count", &self.extra_headers.len())
            .finish()
    }
}

/// WebSocket authentication credential produced after HTTP login / probing.
#[derive(Clone, PartialEq, Eq)]
pub enum WsAuth {
    Ticket(String),
    Token(String),
}

impl fmt::Debug for WsAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ticket(_) => f.write_str("WsAuth::Ticket([REDACTED])"),
            Self::Token(_) => f.write_str("WsAuth::Token([REDACTED])"),
        }
    }
}

/// Metadata discovered during gateway authentication.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSessionInfo {
    pub user_id: Option<String>,
    pub display_name: Option<String>,
    pub provider: Option<String>,
    pub server_version: Option<String>,
    pub auth_required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpTokenKind {
    None,
    SessionToken,
    Bearer,
}

#[derive(Debug, Deserialize)]
struct HealthProbe {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    version: Option<String>,
    #[serde(default, rename = "displayVersion")]
    display_version: Option<String>,
    #[serde(default)]
    auth_required: bool,
}

#[derive(Debug, Deserialize)]
struct AuthMeResponse {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    provider: Option<String>,
}

/// Cookie-aware HTTP client bound to a single `AgentEndpoint`.
#[derive(Debug, Clone)]
pub struct GatewayHttpClient {
    http: reqwest::Client,
    endpoint: AgentEndpoint,
    credentials: GatewayCredentials,
    token_kind: HttpTokenKind,
}

impl GatewayHttpClient {
    /// Create a new cookie-jar HTTP client for the given endpoint and credentials.
    pub fn new(endpoint: AgentEndpoint, credentials: GatewayCredentials) -> Result<Self> {
        endpoint.validate()?;
        let cf_id = credentials
            .cf_access_client_id
            .as_deref()
            .or(endpoint.cf_access_client_id.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let cf_secret = credentials
            .cf_access_client_secret
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty());
        if cf_id.is_some() != cf_secret.is_some() {
            return Err(HermesError::InvalidEndpoint(
                "Cloudflare Access requires both Client ID and Client Secret".to_string(),
            ));
        }
        let http = build_cookie_http_client()?;
        Ok(Self {
            http,
            endpoint,
            credentials,
            token_kind: HttpTokenKind::None,
        })
    }

    pub fn endpoint(&self) -> &AgentEndpoint {
        &self.endpoint
    }

    pub fn credentials(&self) -> &GatewayCredentials {
        &self.credentials
    }

    /// Probe `/api/health`, authenticate via Basic password or token, and mint WS auth.
    pub async fn authenticate_and_mint_ws_auth(&mut self) -> Result<(WsAuth, AuthSessionInfo)> {
        ensure_rustls_provider();
        let health: HealthProbe = self.get_json("/api/health", &[]).await?;
        let server_version = health.display_version.or(health.version);
        if !health.ok {
            return Err(HermesError::Protocol(
                "gateway health endpoint reported ok=false".to_string(),
            ));
        }

        let effective_username = self
            .credentials
            .username
            .as_deref()
            .or(self.endpoint.username.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);

        let use_password = match self.endpoint.auth_mode {
            GatewayAuthMode::Password => true,
            GatewayAuthMode::Token => false,
            GatewayAuthMode::Auto => health.auth_required && effective_username.is_some(),
        };

        if use_password {
            self.token_kind = HttpTokenKind::None;
            let username = effective_username.ok_or_else(|| HermesError::AuthFailed {
                status: 401,
                body: "username is required for password authentication".to_string(),
            })?;
            let login_body = json!({
                "provider": "basic",
                "username": username,
                "password": self.credentials.secret,
                "next": "",
            });
            let _: serde_json::Value = self
                .post_json("/auth/password-login", &[], &login_body)
                .await
                .map_err(|err| match err {
                    HermesError::HttpStatus { status, body, .. } => {
                        HermesError::AuthFailed { status, body }
                    }
                    other => other,
                })?;

            let me: AuthMeResponse = self.get_json("/api/auth/me", &[]).await?;
            let ticket = self.mint_ws_ticket().await?;
            return Ok((
                WsAuth::Ticket(ticket.ticket),
                AuthSessionInfo {
                    user_id: me.user_id,
                    display_name: me.display_name,
                    provider: me.provider,
                    server_version,
                    auth_required: health.auth_required,
                },
            ));
        }

        let token = self.credentials.secret.trim().to_string();
        if health.auth_required && token.is_empty() {
            return Err(HermesError::AuthFailed {
                status: 401,
                body: "token or password is required for authenticated gateway".to_string(),
            });
        }
        self.token_kind = if token.is_empty() {
            HttpTokenKind::None
        } else if health.auth_required {
            HttpTokenKind::Bearer
        } else {
            HttpTokenKind::SessionToken
        };

        let me = self
            .get_json::<AuthMeResponse>("/api/auth/me", &[])
            .await
            .ok();
        Ok((
            WsAuth::Token(token),
            AuthSessionInfo {
                user_id: me.as_ref().and_then(|m| m.user_id.clone()),
                display_name: me.as_ref().and_then(|m| m.display_name.clone()),
                provider: me.as_ref().and_then(|m| m.provider.clone()),
                server_version,
                auth_required: health.auth_required,
            },
        ))
    }

    /// Mint a single-use WebSocket ticket using the active cookie session.
    pub async fn mint_ws_ticket(&self) -> Result<TicketResponse> {
        let resp: TicketResponse =
            self.post_empty("/api/auth/ws-ticket", &[])
                .await
                .map_err(|err| match err {
                    HermesError::HttpStatus { status, body, .. } => {
                        HermesError::TicketMintFailed { status, body }
                    }
                    other => other,
                })?;
        let ticket = resp.ticket.trim().to_string();
        if ticket.is_empty() {
            return Err(HermesError::Protocol(
                "ws-ticket response contained an empty ticket".to_string(),
            ));
        }
        Ok(TicketResponse {
            ticket,
            expires_in: resp.expires_in,
        })
    }

    pub async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let url = self.build_url(path, query)?;
        let req = self.apply_headers(self.http.request(Method::GET, url));
        execute_json(req, path).await
    }

    pub async fn post_json<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: &B,
    ) -> Result<T> {
        let url = self.build_url(path, query)?;
        let req = self
            .apply_headers(self.http.request(Method::POST, url))
            .header(CONTENT_TYPE, "application/json")
            .json(body);
        execute_json(req, path).await
    }

    pub async fn post_empty<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let url = self.build_url(path, query)?;
        let req = self.apply_headers(self.http.request(Method::POST, url));
        execute_json(req, path).await
    }

    pub async fn put_json<T: DeserializeOwned, B: Serialize>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: &B,
    ) -> Result<T> {
        let url = self.build_url(path, query)?;
        let req = self
            .apply_headers(self.http.request(Method::PUT, url))
            .header(CONTENT_TYPE, "application/json")
            .json(body);
        execute_json(req, path).await
    }

    pub async fn delete_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T> {
        let url = self.build_url(path, query)?;
        let req = self.apply_headers(self.http.request(Method::DELETE, url));
        execute_json(req, path).await
    }

    fn resolved_cf_access_pair(&self) -> Option<(&str, &str)> {
        let id = self
            .credentials
            .cf_access_client_id
            .as_deref()
            .or(self.endpoint.cf_access_client_id.as_deref())
            .map(str::trim)
            .filter(|v| !v.is_empty())?;
        let secret = self
            .credentials
            .cf_access_client_secret
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())?;
        Some((id, secret))
    }

    /// Inject Conduit, Cloudflare Access, and custom headers onto a WebSocket upgrade request.
    pub fn apply_ws_headers(&self, headers: &mut WsHeaderMap) {
        insert_ws_header(headers, CONDUIT_CLIENT_HEADER, CONDUIT_CLIENT_VALUE);
        insert_ws_header(headers, CONDUIT_PLATFORM_HEADER, CONDUIT_PLATFORM_VALUE);

        if let Some((id, secret)) = self.resolved_cf_access_pair() {
            insert_ws_header(headers, "CF-Access-Client-Id", id);
            insert_ws_header(headers, "CF-Access-Client-Secret", secret);
        }
        for (k, v) in &self.endpoint.extra_headers {
            insert_ws_header(headers, k, v);
        }
        for (k, v) in &self.credentials.extra_headers {
            insert_ws_header(headers, k, v);
        }
    }

    fn build_url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url> {
        let mut url = self.endpoint.api_url(path)?;
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                if !v.is_empty() {
                    pairs.append_pair(k, v);
                }
            }
        }
        Ok(url)
    }

    fn apply_headers(&self, mut req: RequestBuilder) -> RequestBuilder {
        req = req
            .header(ACCEPT, "application/json")
            .header(CONDUIT_CLIENT_HEADER, CONDUIT_CLIENT_VALUE)
            .header(CONDUIT_PLATFORM_HEADER, CONDUIT_PLATFORM_VALUE);

        match self.token_kind {
            HttpTokenKind::None => {}
            HttpTokenKind::SessionToken => {
                if !self.credentials.secret.trim().is_empty() {
                    req = req.header(SESSION_TOKEN_HEADER, self.credentials.secret.trim());
                }
            }
            HttpTokenKind::Bearer => {
                if !self.credentials.secret.trim().is_empty() {
                    req = req.header(
                        AUTHORIZATION,
                        format!("Bearer {}", self.credentials.secret.trim()),
                    );
                }
            }
        }

        if let Some((id, secret)) = self.resolved_cf_access_pair() {
            req = req
                .header("CF-Access-Client-Id", id)
                .header("CF-Access-Client-Secret", secret);
        }
        for (k, v) in &self.endpoint.extra_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        for (k, v) in &self.credentials.extra_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        req
    }
}
