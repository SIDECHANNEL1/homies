//! `session.list` and `session.active_list` RPC methods with canonical/standalone schema adaptation.

use serde_json::{json, Map, Value};

use crate::client::GatewayConnection;
use crate::error::{HermesError, Result};
use crate::io_loop::RpcOutcomeError;
use crate::rpc_compat::{classify_pre_handler_mismatch, SessionDialect};
use crate::session_types::{ActiveSessionRow, SessionListRow};

/// Maximum `limit` accepted by the installed canonical `session.list` validator.
pub const CANONICAL_SESSION_LIST_MAX_LIMIT: u32 = 200;

fn build_canonical_list_params(
    scope: &str,
    limit: u32,
    include_hidden: bool,
    profile: Option<&str>,
) -> Value {
    let mut params = json!({
        "limit": limit.clamp(1, CANONICAL_SESSION_LIST_MAX_LIMIT),
        "include_hidden": include_hidden,
    });
    let clean_scope = scope.trim();
    if !clean_scope.is_empty() {
        params["scope"] = Value::String(clean_scope.to_string());
    }
    if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        params["profile"] = Value::String(p.to_string());
    }
    params
}

fn build_standalone_list_params(limit: u32, include_hidden: bool, profile: Option<&str>) -> Value {
    let mut params = json!({
        "limit": limit.max(1),
        "include_hidden": include_hidden,
    });
    if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        params["profile"] = Value::String(p.to_string());
    }
    params
}

fn decode_session_rows(value: Value) -> Result<Vec<SessionListRow>> {
    let list_val = value.get("sessions").cloned().unwrap_or(value);
    serde_json::from_value(list_val)
        .map_err(|err| HermesError::Protocol(format!("invalid session.list result: {err}")))
}

impl GatewayConnection {
    /// Fetch live runtime sessions via standalone `session.active_list` (`{profile}`, no `limit`).
    pub async fn sessions_active_list(
        &self,
        profile: Option<&str>,
    ) -> Result<Vec<ActiveSessionRow>> {
        let mut params = Map::new();
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            params.insert("profile".to_string(), Value::String(p.to_string()));
        }
        let value = self
            .call_rpc("session.active_list", Some(Value::Object(params)))
            .await?;
        let list_val = value
            .get("sessions")
            .or_else(|| value.get("active"))
            .or_else(|| value.get("items"))
            .cloned()
            .unwrap_or(value);
        serde_json::from_value(list_val).map_err(|err| {
            HermesError::Protocol(format!("invalid session.active_list result: {err}"))
        })
    }

    /// Fetch `session.list` (or standalone `session.active_list` for `"live"`), clamping canonical
    /// limits to `1..=200`, omitting unsupported `offset`, and learning standalone schema on `scope` rejection.
    pub async fn sessions_list(
        &self,
        scope: &str,
        limit: u32,
        include_hidden: bool,
        profile: Option<&str>,
    ) -> Result<Vec<SessionListRow>> {
        let clean_scope = scope.trim();
        let is_live = clean_scope.eq_ignore_ascii_case("live");
        let initial = self.effective_dialect();

        if initial == SessionDialect::Standalone {
            if is_live {
                let active = self.sessions_active_list(profile).await?;
                return Ok(active
                    .into_iter()
                    .map(ActiveSessionRow::into_session_list_row)
                    .collect());
            }
            let params = build_standalone_list_params(limit, include_hidden, profile);
            match self.call_rpc_detailed("session.list", Some(params)).await {
                Ok(val) => return decode_session_rows(val),
                Err(RpcOutcomeError::Remote(rpc_err)) => {
                    if classify_pre_handler_mismatch(&rpc_err, "session.list").is_some_and(|m| {
                        m.peer_dialect == SessionDialect::Canonical
                            && m.has_any(&["scope", "limit"])
                    }) {
                        self.set_learned_dialect(SessionDialect::Canonical);
                        let retry_scope = if clean_scope.is_empty() {
                            "stored"
                        } else {
                            clean_scope
                        };
                        let retry = build_canonical_list_params(
                            retry_scope,
                            limit,
                            include_hidden,
                            profile,
                        );
                        let val = self.call_rpc("session.list", Some(retry)).await?;
                        return decode_session_rows(val);
                    }
                    return Err(HermesError::RpcError {
                        code: rpc_err.code,
                        message: rpc_err.message,
                    });
                }
                Err(RpcOutcomeError::Transport(err)) => return Err(err),
            }
        }

        let params = build_canonical_list_params(clean_scope, limit, include_hidden, profile);
        match self.call_rpc_detailed("session.list", Some(params)).await {
            Ok(val) => decode_session_rows(val),
            Err(RpcOutcomeError::Remote(rpc_err)) => {
                if classify_pre_handler_mismatch(&rpc_err, "session.list").is_some_and(|m| {
                    m.peer_dialect == SessionDialect::Standalone && m.has_any(&["scope"])
                }) {
                    self.set_learned_dialect(SessionDialect::Standalone);
                    if is_live {
                        let active = self.sessions_active_list(profile).await?;
                        return Ok(active
                            .into_iter()
                            .map(ActiveSessionRow::into_session_list_row)
                            .collect());
                    }
                    let retry = build_standalone_list_params(limit, include_hidden, profile);
                    let val = self.call_rpc("session.list", Some(retry)).await?;
                    return decode_session_rows(val);
                }
                Err(HermesError::RpcError {
                    code: rpc_err.code,
                    message: rpc_err.message,
                })
            }
            Err(RpcOutcomeError::Transport(err)) => Err(err),
        }
    }
}
