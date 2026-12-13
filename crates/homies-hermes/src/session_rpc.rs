//! Canonical 1:1 session, prompt, approval, clarify, and subagent RPC methods.

use serde_json::{json, Map, Value};

use crate::client::GatewayConnection;
use crate::error::{HermesError, Result};
use crate::protocol::{
    ProfileInfo, ServerPromptResponse, SubagentInfo, TranscriptPage, MAX_TRANSCRIPT_PAGE_BYTES,
};
use crate::runtime_rpc::RuntimeDescription;
pub use crate::session_types::{
    GatewayModelOptions, GatewayModelProvider, ModelCapability, SessionListRow,
};

/// Computed `session.create` parameters and optional deferred `config.set` reasoning effort.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCreatePlan {
    /// JSON-RPC parameters object for `session.create`.
    pub params: Value,
    /// Reasoning effort to apply via `config.set` when `session.create` does not advertise `reasoning`.
    pub deferred_reasoning: Option<String>,
}

impl SessionCreatePlan {
    pub(crate) fn with_session_authority(mut self, session_authority: bool) -> Self {
        if session_authority {
            return self;
        }
        if let Some(obj) = self.params.as_object_mut() {
            if let Some(req_id) = obj.remove("request_id") {
                obj.insert("idempotency_key".to_string(), req_id);
            }
        }
        self
    }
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
    if let Some(req_id) = request_id.map(str::trim).filter(|s| !s.is_empty()) {
        params["request_id"] = Value::String(req_id.to_string());
    }
    let advertised = runtime.and_then(RuntimeDescription::session_create_parameters);
    let allows = |key: &str| match advertised.as_deref() {
        Some(list) => list.contains(&key),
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
    if let Some(cur) = cursor.filter(|s| !s.trim().is_empty()) {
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
        self.ready_payload().session_authority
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

    pub async fn sessions_list(
        &self,
        scope: &str,
        limit: u32,
        include_hidden: bool,
        profile: Option<&str>,
    ) -> Result<Vec<SessionListRow>> {
        let mut params = json!({
            "limit": limit,
            "include_hidden": include_hidden,
        });
        if self.is_session_authority() && !scope.trim().is_empty() {
            params["scope"] = Value::String(scope.trim().to_string());
        }
        if let Some(p) = profile.map(str::trim).filter(|s| !s.is_empty()) {
            params["profile"] = Value::String(p.to_string());
        }
        let value = self.call_rpc("session.list", Some(params)).await?;
        let list_val = value.get("sessions").cloned().unwrap_or(value);
        serde_json::from_value(list_val)
            .map_err(|err| HermesError::Protocol(format!("invalid session.list result: {err}")))
    }

    /// Create a 1:1 session using `request_id` on session-authority gateways or
    /// `idempotency_key` on non-authority gateways, sending only allowed parameters
    /// and applying reasoning via `config.set` when `reasoning` is not advertised.
    pub async fn session_create(
        &self,
        request_id: Option<&str>,
        title: Option<&str>,
        profile: Option<&str>,
        model: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> Result<Value> {
        let runtime = self.runtime_description();
        let plan = build_session_create_params(
            runtime.as_ref(),
            request_id,
            title,
            profile,
            model,
            reasoning_effort,
        )
        .with_session_authority(self.is_session_authority());
        let result = self.call_rpc("session.create", Some(plan.params)).await?;
        if let Some(effort) = plan.deferred_reasoning {
            let sid = result
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    result
                        .get("stored_session_id")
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
        let params = build_session_interrupt_params(
            self.is_session_authority(),
            session_id,
            execution_generation,
            profile,
        );
        self.call_rpc("session.interrupt", Some(params)).await
    }

    pub async fn approval_respond(
        &self,
        session_id: &str,
        execution_generation: i64,
        prompt_id: &str,
        choice: &str,
    ) -> Result<Value> {
        let params = if self.is_session_authority() {
            json!({
                "session_id": session_id,
                "execution_generation": execution_generation,
                "prompt_id": prompt_id,
                "choice": choice,
            })
        } else {
            json!({
                "session_id": session_id,
                "choice": choice,
                "request_id": prompt_id,
            })
        };
        self.call_rpc("approval.respond", Some(params)).await
    }

    pub async fn clarify_respond(
        &self,
        session_id: &str,
        execution_generation: i64,
        prompt_id: &str,
        answer: &str,
    ) -> Result<Value> {
        if self.is_session_authority() {
            self.call_rpc(
                "clarify.respond",
                Some(json!({
                    "session_id": session_id,
                    "execution_generation": execution_generation,
                    "prompt_id": prompt_id,
                    "answer": answer,
                })),
            )
            .await
        } else {
            self.call_rpc(
                "clarify.lock",
                Some(json!({
                    "request_id": prompt_id,
                    "question_id": prompt_id,
                    "answer": answer,
                })),
            )
            .await
        }
    }

    pub async fn send_message(&self, session_id: Option<&str>, text: &str) -> Result<Value> {
        let mut params = Map::new();
        params.insert("text".to_string(), Value::String(text.to_string()));
        if let Some(sid) = session_id {
            params.insert("session_id".to_string(), Value::String(sid.to_string()));
        }
        self.call_rpc("message.send", Some(Value::Object(params)))
            .await
    }

    pub async fn respond_server_request(&self, request_id: &str, result: Value) -> Result<()> {
        if !self.is_connected() {
            return Err(HermesError::Disconnected);
        }
        let line = ServerPromptResponse::new(request_id, result).to_ndjson_line()?;
        self.send_raw_text(line).await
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

    pub async fn subagent_list(&self) -> Result<Vec<SubagentInfo>> {
        let value = self.call_rpc("subagent.list", None).await?;
        let list_val = value.get("subagents").cloned().unwrap_or(value);
        serde_json::from_value(list_val)
            .map_err(|err| HermesError::Protocol(format!("invalid subagent.list result: {err}")))
    }

    pub async fn subagent_tail(&self, subagent_id: &str) -> Result<Value> {
        self.call_rpc("subagent.tail", Some(json!({ "subagent_id": subagent_id })))
            .await
    }

    pub async fn subagent_steer(&self, subagent_id: &str, message: &str) -> Result<Value> {
        self.call_rpc(
            "subagent.steer",
            Some(json!({ "subagent_id": subagent_id, "message": message })),
        )
        .await
    }

    pub async fn subagent_interrupt(&self, subagent_id: &str) -> Result<Value> {
        self.call_rpc(
            "subagent.interrupt",
            Some(json!({ "subagent_id": subagent_id })),
        )
        .await
    }
}

#[cfg(test)]
#[path = "session_rpc_test.rs"]
mod tests;
