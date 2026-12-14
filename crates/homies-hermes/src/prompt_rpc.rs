//! `prompt.submit` request building, admission receipts, and `prompt.receipt` reconciliation.
//!
//! Both canonical and standalone gateways accept the shared routing `profile` key and optional
//! `queued` flag. Canonical gateways additionally accept `submission_id`, `input_id`, `surface`,
//! `attachments`, and an object `model_override` (`{"model": ...}`); standalone gateways reject
//! those keys, so unsupported `attachments` or `model_override` requests fail explicitly rather
//! than silently dropping caller intent.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::client::GatewayConnection;
use crate::error::{HermesError, Result};
use crate::io_loop::RpcOutcomeError;
use crate::rpc_compat::{classify_pre_handler_mismatch, SessionDialect};

/// Client surface reported on canonical submissions.
pub const DESKTOP_SURFACE: &str = "desktop";

/// One file the owner should attach to the submitted turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptAttachment {
    pub path: String,
    pub mime: String,
}

/// Inputs for one `prompt.submit` call.
#[derive(Debug, Clone, Copy, Default)]
pub struct PromptSubmitRequest<'a> {
    pub session_id: &'a str,
    pub text: &'a str,
    /// Client idempotency key; also sent as `input_id` on canonical gateways.
    pub submission_id: Option<&'a str>,
    pub profile: Option<&'a str>,
    pub attachments: &'a [PromptAttachment],
    /// Enqueue this turn behind an active turn on canonical session-authority gateways.
    pub queued: bool,
    /// One-shot model override sent only on canonical session-authority gateways.
    pub model_override: Option<&'a str>,
}

/// Build contract-conforming `prompt.submit` params for a canonical or standalone gateway.
pub fn build_prompt_submit_params(
    session_authority: bool,
    req: &PromptSubmitRequest<'_>,
) -> Result<Value> {
    let mut params = json!({
        "session_id": req.session_id,
        "text": req.text,
    });
    if let Some(profile) = req.profile.map(str::trim).filter(|s| !s.is_empty()) {
        params["profile"] = Value::String(profile.to_string());
    }
    if req.queued {
        params["queued"] = Value::Bool(true);
    }
    let clean_override = req.model_override.map(str::trim).filter(|s| !s.is_empty());
    if session_authority {
        params["surface"] = Value::String(DESKTOP_SURFACE.to_string());
        if let Some(sub) = req.submission_id.map(str::trim).filter(|s| !s.is_empty()) {
            params["submission_id"] = Value::String(sub.to_string());
            params["input_id"] = Value::String(sub.to_string());
        }
        if !req.attachments.is_empty() {
            params["attachments"] = serde_json::to_value(req.attachments).map_err(|err| {
                HermesError::Protocol(format!("invalid prompt attachments: {err}"))
            })?;
        }
        if let Some(model) = clean_override {
            params["model_override"] = json!({ "model": model });
        }
    } else {
        if !req.attachments.is_empty() {
            return Err(HermesError::Protocol(
                "attachments need a gateway that is the session authority".to_string(),
            ));
        }
        if clean_override.is_some() {
            return Err(HermesError::Protocol(
                "per-turn model_override is not supported on standalone gateways".to_string(),
            ));
        }
    }
    Ok(params)
}

/// Admission receipt parsed from a `prompt.submit` result (canonical or legacy).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptAdmission {
    pub admission_id: Option<String>,
    /// Canonical stored session id from `ref.session_id`.
    pub session_id: Option<String>,
    /// Admission FIFO sequence; not a transcript ordering key.
    pub sequence: Option<i64>,
    pub status: Option<String>,
    pub execution_generation: Option<i64>,
    /// Durable transcript row written for this input (legacy gateways, when already proven).
    pub user_row_id: Option<i64>,
    pub voice_stopped: bool,
}

impl PromptAdmission {
    pub fn from_value(value: &Value) -> Self {
        Self {
            admission_id: str_of(value.get("admission_id")),
            session_id: str_of(value.get("ref").and_then(|r| r.get("session_id"))),
            sequence: value.get("sequence").and_then(Value::as_i64),
            status: str_of(value.get("status")),
            execution_generation: value.get("execution_generation").and_then(Value::as_i64),
            user_row_id: value.get("user_row_id").and_then(Value::as_i64),
            voice_stopped: value
                .get("voice_stopped")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    /// True when the gateway acknowledged the input in any recognizable way.
    pub fn is_acknowledged(&self) -> bool {
        self.admission_id.is_some() || self.sequence.is_some() || self.status.is_some()
    }
}

/// Durable identifiers a `message.complete` event carries for the finished turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnReceipt {
    /// Explicit message id on the event payload, when a gateway sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Replay sequence of the event envelope; unique per session stream, not a transcript key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    /// Client submission the turn ran (`persisted_turn.submission_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_row_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_row_id: Option<i64>,
}

impl TurnReceipt {
    /// Extract identifiers from a `message.complete` payload and its canonical event envelope.
    pub fn from_event(payload: &Value, envelope: Option<&Value>) -> Self {
        let turn = payload.get("persisted_turn");
        let pick = |key: &str| {
            payload
                .get(key)
                .or_else(|| envelope.and_then(|e| e.get(key)))
        };
        Self {
            message_id: id_of(payload.get("message_id")).or_else(|| id_of(payload.get("id"))),
            event_seq: envelope
                .and_then(|e| e.get("seq"))
                .or_else(|| payload.get("seq"))
                .and_then(Value::as_i64),
            admission_id: str_of(pick("admission_id")),
            submission_id: str_of(turn.and_then(|t| t.get("submission_id")))
                .or_else(|| str_of(payload.get("submission_id"))),
            user_row_id: turn
                .and_then(|t| t.get("user_row_id"))
                .and_then(Value::as_i64),
            assistant_row_id: turn
                .and_then(|t| t.get("final_assistant_row_id"))
                .and_then(Value::as_i64),
        }
    }
}

/// Authoritative execution outcome returned by `prompt.receipt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptOutcome {
    /// Prompt is accepted and waiting in the session queue.
    Queued,
    /// Prompt is currently running or awaiting interactive input.
    Running,
    /// Turn completed and produced a final result.
    Completed,
    /// Turn failed before completing.
    Failed,
    /// Turn was interrupted or cancelled before completing.
    Interrupted,
    /// Any unrecognized status or outcome string from a gateway.
    Other(String),
}

impl Default for PromptOutcome {
    fn default() -> Self {
        Self::Other(String::new())
    }
}

impl PromptOutcome {
    /// Map a gateway `outcome` or `status` string onto a typed [`PromptOutcome`].
    pub fn from_status(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" | "pending" => Self::Queued,
            "running" | "streaming" | "accepted" | "in_progress" | "active" | "waiting" => {
                Self::Running
            }
            "completed" | "complete" | "done" | "succeeded" | "ok" => Self::Completed,
            "failed" | "error" => Self::Failed,
            "interrupted" | "cancelled" | "canceled" | "aborted" | "stopped" => Self::Interrupted,
            _ => Self::Other(raw.trim().to_string()),
        }
    }

    /// True when the admission has reached a terminal state.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Interrupted)
    }
}

/// Authoritative status and optional result parsed from `prompt.receipt`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptReceipt {
    /// Gateway admission identifier.
    pub admission_id: Option<String>,
    /// Canonical stored session id when reported.
    pub session_id: Option<String>,
    /// Client submission id echoed by the gateway.
    pub submission_id: Option<String>,
    /// Raw status string reported by the gateway.
    pub status: Option<String>,
    /// Normalized lifecycle outcome.
    pub outcome: PromptOutcome,
    /// Execution generation of the turn when known.
    pub execution_generation: Option<i64>,
    /// Structured failure detail when the turn failed.
    pub failure_reason: Option<String>,
    /// Machine-readable failure code when supplied by the gateway.
    pub failure_code: Option<String>,
    /// Whether the gateway considers the failure safe to retry.
    pub failure_retryable: Option<bool>,
    /// True when tools or other side effects ran before failure.
    pub partial_side_effects: bool,
    /// Durable transcript user row id when persisted.
    pub user_row_id: Option<i64>,
    /// Durable transcript final assistant row id when persisted.
    pub assistant_row_id: Option<i64>,
}

impl PromptReceipt {
    /// Parse a `prompt.receipt` RPC result, supporting flat or nested `result` shapes.
    pub fn from_value(value: &Value) -> Self {
        let result = value.get("result").filter(|v| v.is_object());
        let turn = result
            .and_then(|r| r.get("persisted_turn"))
            .or_else(|| value.get("persisted_turn"));
        let pick_top = |key: &str| value.get(key).or_else(|| result.and_then(|r| r.get(key)));
        let pick_res = |key: &str| result.and_then(|r| r.get(key)).or_else(|| value.get(key));

        let status = str_of(pick_top("status"));
        let outcome_raw = str_of(pick_res("outcome")).or_else(|| status.clone());
        let outcome = outcome_raw
            .as_deref()
            .map(PromptOutcome::from_status)
            .unwrap_or_default();

        let session_id = str_of(value.get("ref").and_then(|r| r.get("session_id")))
            .or_else(|| str_of(pick_top("session_id")));
        let user_row_id = pick_res("user_row_id").and_then(Value::as_i64).or_else(|| {
            turn.and_then(|t| t.get("user_row_id"))
                .and_then(Value::as_i64)
        });
        let assistant_row_id = pick_res("assistant_row_id")
            .or_else(|| pick_res("final_assistant_row_id"))
            .and_then(Value::as_i64)
            .or_else(|| {
                turn.and_then(|t| {
                    t.get("final_assistant_row_id")
                        .or_else(|| t.get("assistant_row_id"))
                })
                .and_then(Value::as_i64)
            });

        Self {
            admission_id: str_of(pick_top("admission_id")),
            session_id,
            submission_id: str_of(pick_top("submission_id"))
                .or_else(|| str_of(turn.and_then(|t| t.get("submission_id")))),
            status,
            outcome,
            execution_generation: pick_top("execution_generation").and_then(Value::as_i64),
            failure_reason: str_of(pick_res("failure_reason"))
                .or_else(|| str_of(pick_res("error"))),
            failure_code: str_of(pick_res("failure_code")),
            failure_retryable: pick_res("failure_retryable")
                .or_else(|| pick_res("retryable"))
                .and_then(Value::as_bool),
            partial_side_effects: pick_res("partial_side_effects")
                .or_else(|| pick_res("partial"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            user_row_id,
            assistant_row_id,
        }
    }

    /// True when this receipt represents a terminal turn outcome.
    pub fn is_terminal(&self) -> bool {
        self.outcome.is_terminal()
    }

    /// True when the turn failed after producing partial side effects.
    pub fn is_partial_failure(&self) -> bool {
        matches!(self.outcome, PromptOutcome::Failed) && self.partial_side_effects
    }
}

fn str_of(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn id_of(value: Option<&Value>) -> Option<String> {
    str_of(value).or_else(|| value.and_then(Value::as_i64).map(|n| n.to_string()))
}

impl GatewayConnection {
    /// Submit a user turn, adapting to standalone schema only on a proven pre-handler field
    /// validation mismatch and refusing to silently drop unsupported attachments or `model_override`.
    pub async fn prompt_submit(&self, req: &PromptSubmitRequest<'_>) -> Result<Value> {
        let initial = self.effective_dialect();
        let params = build_prompt_submit_params(initial == SessionDialect::Canonical, req)?;
        match self.call_rpc_detailed("prompt.submit", Some(params)).await {
            Ok(val) => Ok(val),
            Err(RpcOutcomeError::Remote(rpc_err)) => {
                if let Some(mismatch) = classify_pre_handler_mismatch(&rpc_err, "prompt.submit") {
                    if initial == SessionDialect::Canonical
                        && mismatch.peer_dialect == SessionDialect::Standalone
                        && mismatch.has_any(&[
                            "surface",
                            "submission_id",
                            "input_id",
                            "attachments",
                            "model_override",
                        ])
                    {
                        self.set_learned_dialect(SessionDialect::Standalone);
                        let retry = build_prompt_submit_params(false, req)?;
                        return self.call_rpc("prompt.submit", Some(retry)).await;
                    }
                    if initial == SessionDialect::Standalone
                        && mismatch.peer_dialect == SessionDialect::Canonical
                        && mismatch.has_any(&["surface", "submission_id", "input_id"])
                    {
                        self.set_learned_dialect(SessionDialect::Canonical);
                        let retry = build_prompt_submit_params(true, req)?;
                        return self.call_rpc("prompt.submit", Some(retry)).await;
                    }
                }
                Err(HermesError::RpcError {
                    code: rpc_err.code,
                    message: rpc_err.message,
                })
            }
            Err(RpcOutcomeError::Transport(err)) => Err(err),
        }
    }

    /// Query the gateway for the authoritative status and optional result of a prompt admission.
    pub async fn prompt_receipt(
        &self,
        admission_id: &str,
        include_result: bool,
    ) -> Result<PromptReceipt> {
        let params = json!({
            "admission_id": admission_id,
            "include_result": include_result,
        });
        let value = self.call_rpc("prompt.receipt", Some(params)).await?;
        Ok(PromptReceipt::from_value(&value))
    }

    /// Request cancellation of a queued prompt admission.
    pub async fn prompt_cancel(&self, session_id: &str, admission_id: &str) -> Result<Value> {
        let params = json!({
            "session_id": session_id,
            "admission_id": admission_id,
        });
        self.call_rpc("prompt.cancel", Some(params)).await
    }
}

#[cfg(test)]
#[path = "prompt_rpc_test.rs"]
mod tests;
