//! Canonical 1:1 session, prompt, approval, clarify, and subagent RPC methods.

use serde_json::{json, Value};

use crate::client::GatewayConnection;
use crate::error::{HermesError, Result};
use crate::io_loop::RpcOutcomeError;
use crate::protocol::{ProfileInfo, TranscriptPage, MAX_TRANSCRIPT_PAGE_BYTES};
use crate::rpc_compat::{
    build_standalone_session_create_params, classify_pre_handler_mismatch,
    classify_pre_handler_mismatch_for_sent, retry_plan_for_session_create_mismatch, SessionDialect,
};
use crate::runtime_rpc::RuntimeDescription;
pub use crate::session_list_rpc::CANONICAL_SESSION_LIST_MAX_LIMIT;
pub use crate::session_types::{
    ActiveSessionRow, GatewayModelOptions, GatewayModelProvider, ModelCapability, SessionListRow,
};

/// Computed `session.create` parameters and optional deferred `config.set` reasoning effort.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCreatePlan {
    /// JSON-RPC parameters object for `session.create`.
    pub params: Value,
    /// Reasoning effort to apply via `config.set` when `session.create` does not advertise `reasoning`.
    pub deferred_reasoning: Option<String>,
}

/// Build contract-conforming `session.create` parameters filtered against optional runtime metadata.
pub fn build_session_create_params(
    runtime: Option<&RuntimeDescription>,
    request_id: Option<&str>,
    title: Option<&str>,
    profile: Option<&str>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> SessionCreatePlan {
    let source = runtime
        .and_then(RuntimeDescription::preferred_session_source)
        .unwrap_or("gui");
    let mut params = json!({ "source": source });
    let advertised = runtime.and_then(RuntimeDescription::session_create_parameters);
    let key_field = match advertised.as_deref() {
        Some(list) if list.contains(&"idempotency_key") && !list.contains(&"request_id") => {
            "idempotency_key"
        }
        _ => "request_id",
    };
    if let Some(req_id) = request_id.map(str::trim).filter(|s| !s.is_empty()) {
        params[key_field] = Value::String(req_id.to_string());
    }
    let allows = |key: &str| match advertised.as_deref() {
        // Canonical `runtime.describe` advertises `CREATE_FIELDS | {title}` and omits the shared
        // routing key `profile`, which both canonical and standalone `session.create` accept.
        Some(list) => key == "profile" || list.contains(&key),
        None => matches!(key, "title" | "profile" | "model"),
    };
    for (key, value) in [("title", title), ("profile", profile), ("model", model)] {
        if allows(key) {
            if let Some(clean) = value.map(str::trim).filter(|s| !s.is_empty()) {
                params[key] = Value::String(clean.to_string());
            }
        }
    }
    let mut deferred_reasoning = None;
    if let Some(r) = reasoning_effort.map(str::trim).filter(|s| !s.is_empty()) {
        if allows("reasoning") {
            params["reasoning"] = Value::String(r.to_string());
        } else if allows("reasoning_effort") {
            params["reasoning_effort"] = Value::String(r.to_string());
        } else {
            deferred_reasoning = Some(r.to_string());
        }
    }
    SessionCreatePlan {
        params,
        deferred_reasoning,
    }
}

/// Build contract-conforming `session.interrupt` parameters for canonical or legacy gateways.
pub fn build_session_interrupt_params(
    session_authority: bool,
    session_id: &str,
    execution_generation: i64,
    profile: Option<&str>,
) -> Value {
    let mut params = json!({ "session_id": session_id });
    if session_authority {
        params["execution_generation"] = Value::from(execution_generation);
    }
    if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        params["profile"] = Value::String(p.to_string());
    }
    params
}

/// Build contract-conforming `session.transcript` parameters, forwarding `profile` when provided.
pub fn build_session_transcript_params(
    session_id: &str,
    cursor: Option<&str>,
    limit: Option<u32>,
    profile: Option<&str>,
) -> Value {
    let mut params = json!({ "session_id": session_id });
    if let Some(cur) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
        params["cursor"] = Value::String(cur.to_string());
    }
    if let Some(lim) = limit {
        params["limit"] = Value::from(lim);
    }
    if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        params["profile"] = Value::String(p.to_string());
    }
    params
}

impl GatewayConnection {
    pub fn is_session_authority(&self) -> bool {
        self.effective_dialect() == SessionDialect::Canonical
    }

    pub async fn gateway_ping(&self) -> Result<bool> {
        let val = self.call_rpc("gateway.ping", None).await?;
        Ok(val.get("ok").and_then(Value::as_bool).unwrap_or(true))
    }

    pub async fn profiles_list(&self) -> Result<Vec<ProfileInfo>> {
        let value = self.call_rpc("profiles.list", None).await?;
        let list_val = value.get("profiles").cloned().unwrap_or(value);
        serde_json::from_value(list_val)
            .map_err(|err| HermesError::Protocol(format!("invalid profiles.list result: {err}")))
    }

    pub async fn model_options(
        &self,
        profile: Option<&str>,
        refresh: bool,
    ) -> Result<GatewayModelOptions> {
        let mut params = json!({
            "explicit_only": false,
            "include_unconfigured": false,
            "refresh": refresh,
        });
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            params["profile"] = Value::String(p.to_string());
        }
        let value = self.call_rpc("model.options", Some(params)).await?;
        let model = value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string);
        let provider = value
            .get("provider")
            .and_then(Value::as_str)
            .map(str::to_string);
        let providers = value
            .get("providers")
            .cloned()
            .map(serde_json::from_value::<Vec<GatewayModelProvider>>)
            .transpose()
            .map_err(|err| {
                HermesError::Protocol(format!("invalid model.options providers: {err}"))
            })?
            .unwrap_or_default();
        Ok(GatewayModelOptions {
            model,
            provider,
            providers,
        })
    }

    pub async fn config_set(
        &self,
        session_id: Option<&str>,
        key: &str,
        value: &str,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut params = json!({ "key": key, "value": value });
        if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            params["session_id"] = Value::String(sid.to_string());
        }
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            params["profile"] = Value::String(p.to_string());
        }
        self.call_rpc("config.set", Some(params)).await
    }

    /// Create a 1:1 session using the connection's active dialect (`request_id` on canonical,
    /// `idempotency_key` on standalone, never both), retrying at most once on a proven
    /// pre-handler validation mismatch and never replaying after `session.create` succeeds.
    pub async fn session_create(
        &self,
        request_id: Option<&str>,
        title: Option<&str>,
        profile: Option<&str>,
        model: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> Result<Value> {
        let runtime = self.runtime_description();
        let initial = self.effective_dialect();
        let plan = match initial {
            SessionDialect::Canonical => build_session_create_params(
                runtime.as_ref(),
                request_id,
                title,
                profile,
                model,
                reasoning_effort,
            ),
            SessionDialect::Standalone => build_standalone_session_create_params(
                request_id,
                title,
                profile,
                model,
                reasoning_effort,
                false,
            ),
        };

        let (result, deferred) = match self
            .call_rpc_detailed("session.create", Some(plan.params.clone()))
            .await
        {
            Ok(val) => (val, plan.deferred_reasoning),
            Err(RpcOutcomeError::Remote(rpc_err)) => {
                let retry = classify_pre_handler_mismatch_for_sent(
                    &rpc_err,
                    "session.create",
                    &plan.params,
                )
                .and_then(|mismatch| {
                    retry_plan_for_session_create_mismatch(
                        initial,
                        &plan,
                        &mismatch,
                        runtime.as_ref(),
                        request_id,
                        title,
                        profile,
                        model,
                        reasoning_effort,
                    )
                });
                let Some((learned, retry_plan)) = retry else {
                    return Err(HermesError::RpcError {
                        code: rpc_err.code,
                        message: rpc_err.message,
                    });
                };
                self.set_learned_dialect(learned);
                let val = self
                    .call_rpc("session.create", Some(retry_plan.params))
                    .await?;
                (val, retry_plan.deferred_reasoning)
            }
            Err(RpcOutcomeError::Transport(err)) => return Err(err),
        };

        if let Some(effort) = deferred {
            let sid = ["session_id", "id", "stored_session_id", "session_key"]
                .into_iter()
                .find_map(|k| {
                    result
                        .get(k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            if let Some(sid) = sid {
                if let Err(err) = self
                    .config_set(Some(sid), "reasoning", &effort, profile)
                    .await
                {
                    tracing::warn!(session_id = sid, error = %err, "failed applying deferred reasoning via config.set");
                }
            }
        }
        Ok(result)
    }

    pub async fn session_resume(&self, session_id: &str, profile: Option<&str>) -> Result<Value> {
        let mut params = json!({ "session_id": session_id });
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            params["profile"] = Value::String(p.to_string());
        }
        self.call_rpc("session.resume", Some(params)).await
    }

    pub async fn session_events_since(
        &self,
        session_id: &str,
        last_sequence: i64,
        profile: Option<&str>,
    ) -> Result<Value> {
        let mut params = json!({
            "session_id": session_id,
        });
        if self.is_session_authority() {
            params["last_sequence"] = Value::from(last_sequence);
        } else {
            params["last_seen"] = Value::from(last_sequence);
        }
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            params["profile"] = Value::String(p.to_string());
        }
        self.call_rpc("session.events.since", Some(params)).await
    }

    /// Interrupt a running turn for `session_id`, passing `profile` when provided.
    pub async fn session_interrupt(
        &self,
        session_id: &str,
        execution_generation: i64,
        profile: Option<&str>,
    ) -> Result<Value> {
        let initial = self.effective_dialect();
        let params = build_session_interrupt_params(
            initial == SessionDialect::Canonical,
            session_id,
            execution_generation,
            profile,
        );
        match self
            .call_rpc_detailed("session.interrupt", Some(params.clone()))
            .await
        {
            Ok(val) => Ok(val),
            Err(RpcOutcomeError::Remote(rpc_err)) => {
                let mismatch_opt = if initial == SessionDialect::Canonical {
                    classify_pre_handler_mismatch_for_sent(&rpc_err, "session.interrupt", &params)
                } else {
                    classify_pre_handler_mismatch(&rpc_err, "session.interrupt")
                };
                if let Some(mismatch) = mismatch_opt
                    .filter(|m| m.peer_dialect != initial && m.has_any(&["execution_generation"]))
                {
                    self.set_learned_dialect(mismatch.peer_dialect);
                    let retry = build_session_interrupt_params(
                        mismatch.peer_dialect == SessionDialect::Canonical,
                        session_id,
                        execution_generation,
                        profile,
                    );
                    return self.call_rpc("session.interrupt", Some(retry)).await;
                }
                Err(HermesError::RpcError {
                    code: rpc_err.code,
                    message: rpc_err.message,
                })
            }
            Err(RpcOutcomeError::Transport(err)) => Err(err),
        }
    }

    pub async fn session_transcript(
        &self,
        session_id: &str,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<TranscriptPage> {
        self.session_transcript_with_profile(session_id, cursor, limit, None)
            .await
    }

    /// Fetch a `session.transcript` page, passing `profile` when non-empty.
    pub async fn session_transcript_with_profile(
        &self,
        session_id: &str,
        cursor: Option<&str>,
        limit: Option<u32>,
        profile: Option<&str>,
    ) -> Result<TranscriptPage> {
        let params = build_session_transcript_params(session_id, cursor, limit, profile);
        let value = self.call_rpc("session.transcript", Some(params)).await?;
        let encoded_len = serde_json::to_vec(&value).map(|b| b.len()).unwrap_or(0);
        if encoded_len > MAX_TRANSCRIPT_PAGE_BYTES {
            return Err(HermesError::Protocol(format!(
                "transcript page exceeded {} bytes limit",
                MAX_TRANSCRIPT_PAGE_BYTES
            )));
        }
        serde_json::from_value(value).map_err(|err| {
            HermesError::Protocol(format!("invalid session.transcript result: {err}"))
        })
    }
}

#[cfg(test)]
#[path = "session_rpc_test.rs"]
mod tests;
