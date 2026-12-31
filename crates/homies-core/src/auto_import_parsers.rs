//! Parsers for `Conduit/connection.json`, `.env`, and loopback URL / slug helpers.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use homies_hermes::{AgentEndpoint, GatewayAuthMode};
use serde::Deserialize;

use crate::auto_import::DiscoveredGateway;

#[derive(Debug, Deserialize)]
struct ConduitConnectionFile {
    #[serde(default)]
    hosts: Vec<ConduitHostEntry>,
}

#[derive(Debug, Deserialize)]
struct ConduitHostEntry {
    #[serde(default)]
    url: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    secrets: Option<serde_json::Value>,
}

/// Parses `Conduit/connection.json` host metadata without invoking OS Keychain decryption.
pub fn parse_conduit_connection_json(path: &Path) -> Vec<DiscoveredGateway> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<ConduitConnectionFile>(&raw) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for host in parsed.hosts {
        let url = host.url.trim().trim_end_matches('/').to_string();
        if url.is_empty() {
            continue;
        }
        let auth_mode = match host
            .method
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("password") => GatewayAuthMode::Password,
            Some("token") => GatewayAuthMode::Token,
            _ => GatewayAuthMode::Auto,
        };
        let label = host
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| host_label_from_url(&url));
        let id = slugify_id(&label, &url);
        let secret = extract_plaintext_conduit_secret(host.secrets.as_ref());
        let needs_credentials = secret.is_none();

        let mut ep = AgentEndpoint::new(id, label, url)
            .with_auth_mode(auth_mode)
            .with_enabled(!needs_credentials)
            .with_role_tag("Conduit.app");
        if let Some(u) = host
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ep = ep.with_username(u);
        }
        if ep.validate().is_ok() {
            out.push(DiscoveredGateway {
                endpoint: ep,
                secret,
                source: "conduit_app",
                needs_credentials,
            });
        }
    }
    out
}

/// Parses key=value lines from a `.env` file without mutating process environment.
pub fn parse_dotenv_map(path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(contents) = std::fs::read_to_string(path) else {
        return map;
    };
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim().strip_prefix("export ").unwrap_or(key).trim();
        if key.is_empty() {
            continue;
        }
        map.insert(key.to_string(), unquote_env_value(val.trim()));
    }
    map
}

fn extract_plaintext_conduit_secret(val: Option<&serde_json::Value>) -> Option<String> {
    let v = val?;
    match v {
        serde_json::Value::Object(map) => ["password", "token"]
            .iter()
            .find_map(|k| map.get(*k).and_then(|s| s.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        serde_json::Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(decoded) = BASE64_STD.decode(trimmed) {
                // Electron safeStorage prefixes OS-encrypted secrets with "v10" or "v11".
                if decoded.starts_with(b"v10") || decoded.starts_with(b"v11") {
                    return None;
                }
            }
            if trimmed.starts_with('{') {
                if let Ok(obj) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    return extract_plaintext_conduit_secret(Some(&obj));
                }
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn is_loopback_http_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if scheme != "http" && scheme != "https" {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn host_label_from_url(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or("gateway")
        .split('/')
        .next()
        .unwrap_or("gateway")
        .split(':')
        .next()
        .unwrap_or("gateway")
        .to_string()
}

fn slugify_text(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn slugify_id(label: &str, url: &str) -> String {
    let base = slugify_text(label);
    if !base.is_empty() {
        return base;
    }
    let host_slug = slugify_text(&host_label_from_url(url));
    if host_slug.is_empty() {
        "gateway".to_string()
    } else {
        host_slug
    }
}

pub(crate) fn ensure_unique_id(base: &str, existing: &mut HashSet<String>) -> String {
    if existing.insert(base.to_string()) {
        return base.to_string();
    }
    let mut idx = 2usize;
    loop {
        let candidate = format!("{base}-{idx}");
        if existing.insert(candidate.clone()) {
            return candidate;
        }
        idx += 1;
    }
}

pub(crate) fn normalize_url_key(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn unquote_env_value(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].to_string()
    } else {
        raw.to_string()
    }
}
