//! Hardened gateway URL validation, canonical destination matching, deep-link parsing,
//! redirect classification, and transport error redaction.

use url::Url;

use crate::error::{HermesError, Result};
use crate::registry::{GatewayAuthMode, ParsedConduitUri};

/// Validate a gateway base HTTP(S) URL without ever echoing raw input on failure.
///
/// Rejects empty strings, control characters, non-HTTP(S) schemes, missing hosts,
/// embedded credentials (`user:pass@`), query strings (`?...`), and fragments (`#...`).
pub fn validate_base_http_url(raw: &str) -> Result<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HermesError::InvalidEndpoint(
            "base_http_url must not be empty".to_string(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(HermesError::InvalidEndpoint(
            "base_http_url must not contain control characters".to_string(),
        ));
    }
    if authority_contains_userinfo(trimmed) {
        return Err(HermesError::InvalidEndpoint(
            "base_http_url must not embed credentials".to_string(),
        ));
    }
    let url = Url::parse(trimmed)
        .map_err(|err| HermesError::InvalidEndpoint(format!("malformed base_http_url: {err}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(HermesError::InvalidEndpoint(format!(
            "unsupported scheme '{}'; expected http or https",
            url.scheme()
        )));
    }
    if url.host_str().filter(|h| !h.is_empty()).is_none() {
        return Err(HermesError::InvalidEndpoint(
            "base_http_url must include a host".to_string(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(HermesError::InvalidEndpoint(
            "base_http_url must not embed credentials".to_string(),
        ));
    }
    if url.query().is_some()
        || url.fragment().is_some()
        || trimmed.contains('?')
        || trimmed.contains('#')
    {
        return Err(HermesError::InvalidEndpoint(
            "base_http_url must not include query parameters or fragments".to_string(),
        ));
    }
    Ok(url)
}

/// Compute a canonical destination key (`scheme://host:effective_port/normalized_path`)
/// used to detect destination changes and prevent cross-origin credential reuse.
pub fn canonical_endpoint_destination(raw_url: &str) -> Result<String> {
    let url = validate_base_http_url(raw_url)?;
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let port = url.port_or_known_default().unwrap_or(0);
    let path = url.path().trim_end_matches('/');
    Ok(format!("{scheme}://{host}:{port}{path}"))
}

/// Parse a `conduit://connect?...` deep link along with an inferred auth mode hint,
/// never echoing the raw URI or embedded secrets in error messages.
pub fn parse_conduit_connect_uri_with_mode(
    raw: &str,
) -> Result<(ParsedConduitUri, Option<GatewayAuthMode>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HermesError::InvalidEndpoint(
            "conduit://connect URI must not be empty".to_string(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(HermesError::InvalidEndpoint(
            "conduit://connect URI must not contain control characters".to_string(),
        ));
    }
    if authority_contains_userinfo(trimmed) {
        return Err(HermesError::InvalidEndpoint(
            "conduit://connect URI must not embed authority credentials".to_string(),
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|err| {
        HermesError::InvalidEndpoint(format!("invalid conduit://connect URI: {err}"))
    })?;
    if parsed.scheme() != "conduit" || parsed.host_str() != Some("connect") {
        return Err(HermesError::InvalidEndpoint(
            "expected conduit://connect?... URI".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(HermesError::InvalidEndpoint(
            "conduit://connect URI must not embed authority credentials".to_string(),
        ));
    }
    if !matches!(parsed.path(), "" | "/") || parsed.fragment().is_some() {
        return Err(HermesError::InvalidEndpoint(
            "conduit://connect URI must not contain path segments or fragments".to_string(),
        ));
    }

    let mut base_url = None;
    let mut username = None;
    let mut password = None;
    let mut token = None;

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "url" | "address" => {
                let val = v.trim();
                if !val.is_empty() {
                    base_url = Some(val.to_string());
                }
            }
            "username" | "user" => {
                let val = v.trim();
                if !val.is_empty() {
                    username = Some(val.to_string());
                }
            }
            "password" | "pass" if !v.is_empty() => {
                password = Some(v.into_owned());
            }
            "token" if !v.is_empty() => {
                token = Some(v.trim().to_string());
            }
            _ => {}
        }
    }

    let base_http_url = base_url.ok_or_else(|| {
        HermesError::InvalidEndpoint("conduit://connect URI missing 'url' parameter".to_string())
    })?;
    let _ = validate_base_http_url(&base_http_url)?;

    let mode_hint = if username.is_some() {
        Some(GatewayAuthMode::Password)
    } else if password.is_none() && token.is_some() {
        Some(GatewayAuthMode::Token)
    } else {
        None
    };

    Ok((
        ParsedConduitUri {
            base_http_url,
            username,
            password: password.or(token),
        },
        mode_hint,
    ))
}

/// True when an HTTP redirect `Location` header points to a Cloudflare Access login gate.
pub fn is_cloudflare_access_redirect(location: Option<&str>) -> bool {
    let Some(loc) = location.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = loc.to_ascii_lowercase();
    if lower.contains("/cdn-cgi/access/login") {
        return true;
    }
    if let Ok(parsed) = Url::parse(loc) {
        if let Some(host) = parsed.host_str() {
            let h = host.to_ascii_lowercase();
            return h == "cloudflareaccess.com" || h.ends_with(".cloudflareaccess.com");
        }
    }
    false
}

/// Extract only `scheme://host[:port]` from a redirect `Location`, discarding userinfo,
/// path tokens, query strings, and fragments so redirect errors never leak sensitive URIs.
pub fn sanitized_redirect_origin(location: Option<&str>) -> Option<String> {
    let loc = location.map(str::trim).filter(|s| !s.is_empty())?;
    let parsed = Url::parse(loc).ok()?;
    if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
        return None;
    }
    let host = parsed.host_str()?;
    match parsed.port() {
        Some(port) => Some(format!("{}://{host}:{port}", parsed.scheme())),
        None => Some(format!("{}://{host}", parsed.scheme())),
    }
}

/// Redact secrets, query tokens/tickets, subprotocol tickets, and `conduit://` URIs from error text.
pub fn redact_sensitive_error(raw: &str, secrets: &[&str]) -> String {
    let mut out = raw.to_string();
    for secret in secrets {
        let s = secret.trim();
        if !s.is_empty() {
            out = out.replace(s, "[REDACTED]");
        }
    }
    const URI_TERMS: &[char] = &[' ', '\t', '\r', '\n', '\'', '"', ')'];
    const TICKET_TERMS: &[char] = &[' ', '\t', '\r', '\n', ',', '\'', '"', ')'];
    out = redact_prefixed_token(&out, "conduit://", URI_TERMS);
    out = redact_prefixed_token(&out, "hermes-gateway-ticket.", TICKET_TERMS);
    for key in [
        "ticket=",
        "token=",
        "password=",
        "pass=",
        "secret=",
        "cf_access_client_secret=",
    ] {
        out = redact_query_value(&out, key);
    }
    out
}

fn authority_contains_userinfo(trimmed: &str) -> bool {
    let Some((_, rest)) = trimmed.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    authority.contains('@')
}

fn redact_prefixed_token(input: &str, prefix: &str, terminators: &[char]) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        result.push_str(&rest[..idx]);
        result.push_str(prefix);
        result.push_str("[REDACTED]");
        let after = &rest[idx + prefix.len()..];
        let end = after.find(terminators).unwrap_or(after.len());
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

fn redact_query_value(input: &str, key: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = find_ascii_case_insensitive(rest, key) {
        result.push_str(&rest[..idx + key.len()]);
        result.push_str("[REDACTED]");
        let after = &rest[idx + key.len()..];
        let end = after
            .find(['&', ' ', '\t', '\r', '\n', '\'', '"', ')', '#'])
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    result.push_str(rest);
    result
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    haystack.to_ascii_lowercase().find(needle_lower)
}
