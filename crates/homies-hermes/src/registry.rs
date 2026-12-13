//! Multi-gateway Hermes fleet registry, endpoint URL derivation, and Conduit URI parsing.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::endpoint_url::{
    canonical_endpoint_destination, parse_conduit_connect_uri_with_mode, validate_base_http_url,
};
use crate::error::{HermesError, Result};

const SOCKET_TICKET_PATH: &str = "/api/auth/ws-ticket";
const GATEWAY_WS_PATH: &str = "/api/ws";

fn default_enabled() -> bool {
    true
}

/// Authentication strategy for connecting to a Hermes gateway.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayAuthMode {
    #[default]
    Auto,
    Password,
    Token,
}

/// Parsed fields from a `conduit://connect?url=...&username=...&password=...` deep link.
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedConduitUri {
    pub base_http_url: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for ParsedConduitUri {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedConduitUri")
            .field("base_http_url", &self.base_http_url)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// Parse a `conduit://connect?url=...&username=...&password=...` deep-link URI.
pub fn parse_conduit_connect_uri(raw: &str) -> Result<ParsedConduitUri> {
    let (parsed, _) = parse_conduit_connect_uri_with_mode(raw)?;
    Ok(parsed)
}

/// Configuration for a single Hermes Agent gateway endpoint.
///
/// Passwords, session tokens, and Cloudflare Access client secrets are intentionally
/// omitted; credentials belong in the OS keystore and are supplied only at connection time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEndpoint {
    pub id: String,
    pub display_name: String,
    pub base_http_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_tag: Option<String>,
    #[serde(default)]
    pub auth_mode: GatewayAuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cf_access_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_headers: BTreeMap<String, String>,
}

impl AgentEndpoint {
    /// Create a new enabled endpoint with `GatewayAuthMode::Auto`.
    pub fn new(
        id: impl Into<String>,
        display_name: impl Into<String>,
        base_http_url: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            display_name: display_name.into(),
            base_http_url: base_http_url.into(),
            profile: None,
            enabled: true,
            role_tag: None,
            auth_mode: GatewayAuthMode::Auto,
            username: None,
            accent_color: None,
            cf_access_client_id: None,
            extra_headers: BTreeMap::new(),
        }
    }

    pub fn with_profile(mut self, profile: impl Into<String>) -> Self {
        self.profile = Some(profile.into());
        self
    }

    pub fn with_role_tag(mut self, role_tag: impl Into<String>) -> Self {
        self.role_tag = Some(role_tag.into());
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn with_auth_mode(mut self, mode: GatewayAuthMode) -> Self {
        self.auth_mode = mode;
        self
    }

    pub fn with_username(mut self, username: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self
    }

    pub fn with_accent_color(mut self, color: impl Into<String>) -> Self {
        self.accent_color = Some(color.into());
        self
    }

    pub fn with_cf_access_client_id(mut self, id: impl Into<String>) -> Self {
        self.cf_access_client_id = Some(id.into());
        self
    }

    pub fn with_extra_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.insert(name.into(), value.into());
        self
    }

    /// Validate endpoint identifiers, optional header metadata, and base HTTP(S) URL.
    pub fn validate(&self) -> Result<()> {
        let id = self.id.trim();
        if id.is_empty() {
            return Err(HermesError::InvalidEndpoint(
                "endpoint id must not be empty".to_string(),
            ));
        }
        if id.chars().any(char::is_control) {
            return Err(HermesError::InvalidEndpoint(
                "endpoint id must not contain control characters".to_string(),
            ));
        }
        if self.display_name.trim().is_empty() {
            return Err(HermesError::InvalidEndpoint(
                "endpoint display_name must not be empty".to_string(),
            ));
        }
        if self.display_name.chars().any(char::is_control) {
            return Err(HermesError::InvalidEndpoint(
                "endpoint display_name must not contain control characters".to_string(),
            ));
        }
        if self
            .username
            .as_deref()
            .is_some_and(|u| u.chars().any(char::is_control))
        {
            return Err(HermesError::InvalidEndpoint(
                "endpoint username must not contain control characters".to_string(),
            ));
        }
        if self
            .cf_access_client_id
            .as_deref()
            .is_some_and(|id| id.chars().any(char::is_control))
        {
            return Err(HermesError::InvalidEndpoint(
                "cf_access_client_id must not contain control characters".to_string(),
            ));
        }
        for (name, val) in &self.extra_headers {
            if name.trim().is_empty()
                || name.chars().any(char::is_control)
                || val.chars().any(char::is_control)
            {
                return Err(HermesError::InvalidEndpoint(
                    "extra_headers must not contain empty names or control characters".to_string(),
                ));
            }
        }
        let _ = validate_base_http_url(&self.base_http_url)?;
        Ok(())
    }

    /// Canonical destination (`scheme://host:effective_port/normalized_path`) for this endpoint.
    pub fn canonical_destination(&self) -> Result<String> {
        canonical_endpoint_destination(&self.base_http_url)
    }

    /// True when both endpoints point to the exact same normalized scheme, host, port, and base path.
    pub fn same_destination(&self, other: &Self) -> bool {
        let Ok(a) = self.canonical_destination() else {
            return false;
        };
        other.canonical_destination().is_ok_and(|b| a == b)
    }

    /// Derive an HTTP URL under this endpoint's base URL (e.g., `/api/health`).
    pub fn api_url(&self, path: &str) -> Result<Url> {
        let mut url = validate_base_http_url(&self.base_http_url)?;
        let base_path = url.path().trim_end_matches('/');
        let rel = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        let joined_path = if base_path.is_empty() {
            rel
        } else {
            format!("{base_path}{rel}")
        };
        url.set_path(&joined_path);
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }

    /// Derive the authenticated HTTP WebSocket ticket URL (`/api/auth/ws-ticket`).
    pub fn ticket_url(&self) -> Result<Url> {
        self.api_url(SOCKET_TICKET_PATH)
    }

    /// Derive the gateway WebSocket URL (`http` -> `ws`, `https` -> `wss`, path `/api/ws`).
    pub fn ws_url(&self) -> Result<Url> {
        let mut url = validate_base_http_url(&self.base_http_url)?;
        let target_scheme = match url.scheme() {
            "http" => "ws",
            "https" => "wss",
            other => {
                return Err(HermesError::InvalidEndpoint(format!(
                    "unsupported scheme '{other}'; expected http or https"
                )));
            }
        };
        url.set_scheme(target_scheme).map_err(|()| {
            HermesError::InvalidEndpoint("failed to convert URL scheme to WebSocket".to_string())
        })?;
        let base_path = url.path().trim_end_matches('/');
        let joined_path = if base_path.is_empty() {
            GATEWAY_WS_PATH.to_string()
        } else {
            format!("{base_path}{GATEWAY_WS_PATH}")
        };
        url.set_path(&joined_path);
        url.set_query(None);
        url.set_fragment(None);
        Ok(url)
    }

    /// Derive the gateway WebSocket URL with a single query pair (e.g., `ticket=...` or `token=...`).
    pub fn ws_url_with_query(&self, key: &str, value: &str) -> Result<Url> {
        let mut url = self.ws_url()?;
        url.query_pairs_mut().clear().append_pair(key, value);
        Ok(url)
    }
}

/// Serializable registry managing multiple Hermes Agent fleet endpoints.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetRegistry {
    #[serde(default)]
    endpoints: Vec<AgentEndpoint>,
}

impl FleetRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, endpoint: AgentEndpoint) -> Result<()> {
        endpoint.validate()?;
        if self.endpoints.iter().any(|item| item.id == endpoint.id) {
            return Err(HermesError::InvalidEndpoint(format!(
                "duplicate endpoint id '{}'",
                endpoint.id
            )));
        }
        self.endpoints.push(endpoint);
        Ok(())
    }

    pub fn update(&mut self, endpoint: AgentEndpoint) -> Result<()> {
        endpoint.validate()?;
        let slot = self
            .endpoints
            .iter_mut()
            .find(|item| item.id == endpoint.id)
            .ok_or_else(|| {
                HermesError::InvalidEndpoint(format!("endpoint id '{}' not found", endpoint.id))
            })?;
        *slot = endpoint;
        Ok(())
    }

    pub fn upsert(&mut self, endpoint: AgentEndpoint) -> Result<()> {
        endpoint.validate()?;
        if let Some(slot) = self
            .endpoints
            .iter_mut()
            .find(|item| item.id == endpoint.id)
        {
            *slot = endpoint;
        } else {
            self.endpoints.push(endpoint);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Option<AgentEndpoint> {
        let pos = self.endpoints.iter().position(|item| item.id == id)?;
        Some(self.endpoints.remove(pos))
    }

    pub fn find(&self, id: &str) -> Option<&AgentEndpoint> {
        self.endpoints.iter().find(|item| item.id == id)
    }

    pub fn list(&self) -> &[AgentEndpoint] {
        &self.endpoints
    }

    pub fn enabled_endpoints(&self) -> Vec<&AgentEndpoint> {
        self.endpoints.iter().filter(|item| item.enabled).collect()
    }

    pub fn len(&self) -> usize {
        self.endpoints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.endpoints.is_empty()
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self)
            .map_err(|err| HermesError::Protocol(format!("failed to serialize registry: {err}")))
    }

    pub fn from_json(raw: &str) -> Result<Self> {
        let parsed: Self = serde_json::from_str(raw).map_err(|err| {
            HermesError::Protocol(format!("failed to parse registry JSON: {err}"))
        })?;
        let mut seen = HashSet::with_capacity(parsed.endpoints.len());
        for endpoint in &parsed.endpoints {
            endpoint.validate()?;
            if !seen.insert(endpoint.id.clone()) {
                return Err(HermesError::InvalidEndpoint(format!(
                    "duplicate endpoint id '{}' in registry JSON",
                    endpoint.id
                )));
            }
        }
        Ok(parsed)
    }
}
