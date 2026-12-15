//! Gateway endpoint normalization, cross-destination credential-reuse guards,
//! atomic keystore updates with rollback, and error redaction helpers.

use homies_hermes::{
    redact_sensitive_error, AgentEndpoint, GatewayAuthMode, GatewayCredentials, HermesError,
};
use homies_security::KeyStore;

use crate::engine::{gateway_cf_secret_account, gateway_secret_account};
use crate::error::{CoreError, CoreResult};

pub(crate) struct ResolvedEditCredentials {
    pub endpoint: AgentEndpoint,
    pub next_secret: Option<String>,
    pub next_cf_secret: Option<String>,
    pub is_new_secret: bool,
    pub is_new_cf_secret: bool,
    pub same_destination: bool,
}

fn clean_opt(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn clean_str_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Trim and validate an [`AgentEndpoint`], stripping empty optional fields.
pub(crate) fn normalize_endpoint(mut ep: AgentEndpoint) -> CoreResult<AgentEndpoint> {
    ep.id = ep.id.trim().to_string();
    if ep.id.chars().any(char::is_whitespace) {
        return Err(CoreError::InvalidCommand(
            "gateway id must not contain whitespace".to_string(),
        ));
    }
    ep.display_name = ep.display_name.trim().to_string();
    ep.base_http_url = ep.base_http_url.trim().to_string();
    ep.profile = clean_opt(ep.profile);
    ep.role_tag = clean_opt(ep.role_tag);
    ep.username = if ep.auth_mode == GatewayAuthMode::Token {
        None
    } else {
        clean_opt(ep.username)
    };
    ep.accent_color = clean_opt(ep.accent_color);
    ep.cf_access_client_id = clean_opt(ep.cf_access_client_id);
    ep.validate()?;
    Ok(ep)
}

/// Validate and build credentials for a brand-new gateway registration.
pub(crate) fn resolve_add_credentials(
    raw_endpoint: AgentEndpoint,
    secret: &str,
    cf_secret: Option<&str>,
) -> CoreResult<(
    AgentEndpoint,
    Option<String>,
    Option<String>,
    GatewayCredentials,
)> {
    let endpoint = normalize_endpoint(raw_endpoint)?;
    let next_secret = clean_str_opt(Some(secret));
    let next_cf = clean_str_opt(cf_secret);

    if endpoint.cf_access_client_id.is_some() != next_cf.is_some() {
        return Err(CoreError::InvalidCommand(
            "Cloudflare Access requires both Client ID and Client Secret".to_string(),
        ));
    }
    if endpoint.auth_mode == GatewayAuthMode::Password
        && (endpoint.username.is_none() || next_secret.is_none())
    {
        return Err(CoreError::InvalidCommand(
            "Username and password are required for password authentication".to_string(),
        ));
    }

    let creds = build_credentials(&endpoint, next_secret.as_deref(), next_cf.as_deref());
    Ok((endpoint, next_secret, next_cf, creds))
}

/// Validate an edit against an existing endpoint, preventing stored credential reuse across
/// changed destinations, changed usernames, incompatible auth modes, or changed CF client IDs,
/// while preserving existing same-target credentials and clearing obsolete ones.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_edit_credentials(
    prev: &AgentEndpoint,
    raw_next: AgentEndpoint,
    prev_secret: Option<String>,
    prev_cf_secret: Option<String>,
    supplied_secret: Option<&str>,
    supplied_cf_secret: Option<&str>,
    clear_secret: bool,
    clear_cf_secret: bool,
) -> CoreResult<ResolvedEditCredentials> {
    let mut endpoint = normalize_endpoint(raw_next)?;
    let same_destination = prev.same_destination(&endpoint);
    if same_destination && endpoint.extra_headers.is_empty() && !prev.extra_headers.is_empty() {
        endpoint.extra_headers = prev.extra_headers.clone();
    }

    let new_sec = clean_str_opt(supplied_secret);
    let new_cf = clean_str_opt(supplied_cf_secret);
    let mut is_new_secret = false;
    let mut is_new_cf_secret = false;

    let next_secret = if let Some(s) = new_sec {
        is_new_secret = true;
        Some(s)
    } else if clear_secret {
        if endpoint.auth_mode == GatewayAuthMode::Password {
            return Err(CoreError::InvalidCommand(
                "Password auth requires a password; switch auth mode before clearing".to_string(),
            ));
        }
        None
    } else if !same_destination {
        if prev_secret.is_some()
            && matches!(
                endpoint.auth_mode,
                GatewayAuthMode::Password | GatewayAuthMode::Token
            )
        {
            return Err(CoreError::InvalidCommand(
                "Gateway URL changed; re-enter credentials for the new destination".to_string(),
            ));
        }
        if endpoint.auth_mode == GatewayAuthMode::Password {
            return Err(CoreError::InvalidCommand(
                "Username and password are required for password authentication".to_string(),
            ));
        }
        None
    } else {
        validate_same_target_secret_reuse(prev, &endpoint, prev_secret.as_deref())?;
        prev_secret
    };

    if endpoint.auth_mode == GatewayAuthMode::Password && endpoint.username.is_none() {
        return Err(CoreError::InvalidCommand(
            "Username is required for password authentication".to_string(),
        ));
    }

    let next_cf_secret = match endpoint.cf_access_client_id.as_deref() {
        None => {
            if new_cf.is_some() {
                return Err(CoreError::InvalidCommand(
                    "Cloudflare Access Client ID is required when Client Secret is provided"
                        .to_string(),
                ));
            }
            None
        }
        Some(cf_id) => {
            if let Some(cfs) = new_cf {
                is_new_cf_secret = true;
                Some(cfs)
            } else if clear_cf_secret {
                return Err(CoreError::InvalidCommand(
                    "Cloudflare Access Client Secret cannot be cleared while Client ID is set"
                        .to_string(),
                ));
            } else if !same_destination {
                return Err(CoreError::InvalidCommand(
                    "Gateway URL changed; re-enter CF Access Client Secret for new URL".to_string(),
                ));
            } else if prev.cf_access_client_id.as_deref() != Some(cf_id) {
                return Err(CoreError::InvalidCommand(
                    "Cloudflare Access Client ID changed; enter the matching Client Secret"
                        .to_string(),
                ));
            } else if prev_cf_secret.is_none() {
                return Err(CoreError::InvalidCommand(
                    "Cloudflare Access Client Secret is required when Client ID is set".to_string(),
                ));
            } else {
                prev_cf_secret
            }
        }
    };

    Ok(ResolvedEditCredentials {
        endpoint,
        next_secret,
        next_cf_secret,
        is_new_secret,
        is_new_cf_secret,
        same_destination,
    })
}

/// Resolve in-memory credentials for a non-persisting connection test, enforcing the same
/// cross-destination and Cloudflare Access credential-reuse protections as [`resolve_edit_credentials`].
pub(crate) fn resolve_test_credentials(
    existing: Option<&AgentEndpoint>,
    raw_candidate: AgentEndpoint,
    stored_secret: Option<String>,
    stored_cf_secret: Option<String>,
    supplied_secret: &str,
    supplied_cf_secret: Option<&str>,
) -> CoreResult<(AgentEndpoint, GatewayCredentials)> {
    let mut candidate = normalize_endpoint(raw_candidate)?;
    let same_dest = existing.is_some_and(|ex| ex.same_destination(&candidate));
    if let Some(ex) = existing.filter(|ex| {
        same_dest && candidate.extra_headers.is_empty() && !ex.extra_headers.is_empty()
    }) {
        candidate.extra_headers = ex.extra_headers.clone();
    }

    let new_sec = clean_str_opt(Some(supplied_secret));
    let new_cf = clean_str_opt(supplied_cf_secret);

    let eff_sec = if let Some(s) = new_sec {
        Some(s)
    } else if let Some(ex) = existing {
        if !same_dest {
            if stored_secret.is_some()
                && matches!(
                    candidate.auth_mode,
                    GatewayAuthMode::Password | GatewayAuthMode::Token
                )
            {
                return Err(CoreError::InvalidCommand(
                    "Destination URL changed; enter credentials for the new URL to test"
                        .to_string(),
                ));
            }
            None
        } else {
            validate_same_target_secret_reuse(ex, &candidate, stored_secret.as_deref())?;
            stored_secret
        }
    } else {
        None
    };

    if candidate.auth_mode == GatewayAuthMode::Password
        && (candidate.username.is_none() || eff_sec.is_none())
    {
        return Err(CoreError::InvalidCommand(
            "Username and password are required for password authentication".to_string(),
        ));
    }

    let eff_cf = match candidate.cf_access_client_id.as_deref() {
        None => {
            if new_cf.is_some() {
                return Err(CoreError::InvalidCommand(
                    "Cloudflare Access Client ID is required when Client Secret is provided"
                        .to_string(),
                ));
            }
            None
        }
        Some(cf_id) => {
            if let Some(cfs) = new_cf {
                Some(cfs)
            } else if let Some(ex) = existing {
                if !same_dest {
                    return Err(CoreError::InvalidCommand(
                        "Destination URL changed; enter CF Access Client Secret to test"
                            .to_string(),
                    ));
                }
                if ex.cf_access_client_id.as_deref() != Some(cf_id) || stored_cf_secret.is_none() {
                    return Err(CoreError::InvalidCommand(
                        "Cloudflare Access Client Secret is required for the configured Client ID"
                            .to_string(),
                    ));
                }
                stored_cf_secret
            } else {
                return Err(CoreError::InvalidCommand(
                    "Cloudflare Access Client Secret is required when Client ID is set".to_string(),
                ));
            }
        }
    };

    let creds = build_credentials(&candidate, eff_sec.as_deref(), eff_cf.as_deref());
    Ok((candidate, creds))
}

fn validate_same_target_secret_reuse(
    prev: &AgentEndpoint,
    next: &AgentEndpoint,
    stored_secret: Option<&str>,
) -> CoreResult<()> {
    if next.auth_mode == GatewayAuthMode::Password {
        if stored_secret.is_none() {
            return Err(CoreError::InvalidCommand(
                "Password is required for password authentication".to_string(),
            ));
        }
        if prev.username != next.username {
            return Err(CoreError::InvalidCommand(
                "Username changed; re-enter the password for this user".to_string(),
            ));
        }
        if prev.auth_mode == GatewayAuthMode::Token {
            return Err(CoreError::InvalidCommand(
                "Switching from token to password authentication requires entering a password"
                    .to_string(),
            ));
        }
    } else if next.auth_mode == GatewayAuthMode::Token
        && prev.auth_mode == GatewayAuthMode::Password
        && stored_secret.is_some()
    {
        return Err(CoreError::InvalidCommand(
            "Switching from password to token auth requires a token or clear".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn build_credentials(
    endpoint: &AgentEndpoint,
    secret: Option<&str>,
    cf_secret: Option<&str>,
) -> GatewayCredentials {
    GatewayCredentials {
        username: endpoint.username.clone(),
        secret: secret.unwrap_or_default().to_string(),
        cf_access_client_id: endpoint.cf_access_client_id.clone(),
        cf_access_client_secret: endpoint
            .cf_access_client_id
            .as_ref()
            .and_then(|_| cf_secret.map(str::to_string)),
        extra_headers: endpoint.extra_headers.clone(),
    }
}

/// Apply `(next_secret, next_cf)` to the keystore, rolling back `secret` if `cf_secret` fails.
pub(crate) fn apply_keystore_pair(
    keystore: &dyn KeyStore,
    id: &str,
    prev_secret: Option<&str>,
    next_secret: Option<&str>,
    next_cf: Option<&str>,
) -> CoreResult<()> {
    write_keystore_slot(keystore, &gateway_secret_account(id), next_secret)?;
    if let Err(err) = write_keystore_slot(keystore, &gateway_cf_secret_account(id), next_cf) {
        let _ = write_keystore_slot(keystore, &gateway_secret_account(id), prev_secret);
        return Err(CoreError::Security(err));
    }
    Ok(())
}

/// Best-effort rollback of both keystore slots to their prior values on partial save failure.
pub(crate) fn restore_keystore_pair(
    keystore: &dyn KeyStore,
    id: &str,
    prev_secret: Option<&str>,
    prev_cf: Option<&str>,
) {
    let _ = write_keystore_slot(keystore, &gateway_secret_account(id), prev_secret);
    let _ = write_keystore_slot(keystore, &gateway_cf_secret_account(id), prev_cf);
}

fn write_keystore_slot(
    keystore: &dyn KeyStore,
    account: &str,
    value: Option<&str>,
) -> Result<(), homies_security::SecurityError> {
    match value.filter(|s| !s.is_empty()) {
        Some(secret) => keystore.set_secret(account, secret),
        None => keystore.delete_secret(account),
    }
}

pub(crate) fn sanitize_hermes_err(err: HermesError, creds: &GatewayCredentials) -> CoreError {
    let cf = creds.cf_access_client_secret.as_deref().unwrap_or("");
    let secrets = [creds.secret.as_str(), cf];
    let sanitized = match err {
        HermesError::InvalidEndpoint(msg) => {
            HermesError::InvalidEndpoint(redact_sensitive_error(&msg, &secrets))
        }
        HermesError::AuthFailed { status, body } => HermesError::AuthFailed {
            status,
            body: redact_sensitive_error(&body, &secrets),
        },
        HermesError::TicketMintFailed { status, body } => HermesError::TicketMintFailed {
            status,
            body: redact_sensitive_error(&body, &secrets),
        },
        HermesError::HttpStatus { status, path, body } => HermesError::HttpStatus {
            status,
            path,
            body: redact_sensitive_error(&body, &secrets),
        },
        HermesError::WebSocket(msg) => {
            HermesError::WebSocket(redact_sensitive_error(&msg, &secrets))
        }
        HermesError::Protocol(msg) => HermesError::Protocol(redact_sensitive_error(&msg, &secrets)),
        HermesError::RpcError { code, message } => HermesError::RpcError {
            code,
            message: redact_sensitive_error(&message, &secrets),
        },
        other => other,
    };
    CoreError::Hermes(sanitized)
}
