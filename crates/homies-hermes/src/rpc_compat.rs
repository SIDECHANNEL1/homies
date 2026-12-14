//! Connection-scoped dialect detection and strict pre-handler validation matching.
//!
//! Hermes gateways validate JSON-RPC parameters before running any handler in two ways:
//! - Standalone `METHODS` dispatch returns `4000` with
//!   `invalid params for <method>: <field>: Extra inputs are not permitted` (optionally
//!   followed by a ` — the client and ...` suffix).
//! - Canonical `CANONICAL_METHODS` dispatch returns `4001` (`invalid_params`) with
//!   `data.reason = "invalid_params"` and a non-empty `data.fields` array.
//!
//! Generic `4000`/`4001` errors, `stale_generation`, permissions, timeouts, and drops are
//! never treated as pre-handler schema mismatches.

use serde_json::{json, Value};

use crate::protocol::RpcErrorObject;
use crate::runtime_rpc::RuntimeDescription;
use crate::session_rpc::{build_session_create_params, SessionCreatePlan};

/// Wire validator dialect spoken by a connected Hermes gateway endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionDialect {
    /// Canonical `CANONICAL_METHODS` session-authority controls.
    Canonical,
    /// Standalone dashboard `METHODS` validator.
    Standalone,
}

/// Proven pre-handler parameter validation rejection returned before any RPC handler ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ValidationMismatch {
    pub peer_dialect: SessionDialect,
    pub fields: Vec<String>,
}

impl ValidationMismatch {
    pub fn has_any(&self, names: &[&str]) -> bool {
        self.fields
            .iter()
            .any(|f| names.iter().any(|expected| f == expected))
    }
}

/// Classify a JSON-RPC error object as a proven pre-handler schema rejection for `expected_method`.
pub(crate) fn classify_pre_handler_mismatch(
    err: &RpcErrorObject,
    expected_method: &str,
) -> Option<ValidationMismatch> {
    if err.code == 4001 {
        if err.message != "invalid_params" {
            return None;
        }
        let data = err.data.as_ref()?.as_object()?;
        if data.get("reason").and_then(Value::as_str) != Some("invalid_params") {
            return None;
        }
        let arr = data.get("fields")?.as_array()?;
        if arr.is_empty() {
            return None;
        }
        let mut fields = Vec::new();
        for item in arr {
            let field = item.as_str()?;
            if !is_top_level_field_name(field) {
                return None;
            }
            if !fields.iter().any(|existing| existing == field) {
                fields.push(field.to_string());
            }
        }
        return Some(ValidationMismatch {
            peer_dialect: SessionDialect::Canonical,
            fields,
        });
    }

    if err.code == 4000 {
        let head = err
            .message
            .split_once(" — ")
            .map_or(err.message.as_str(), |(h, _)| h);
        let prefix = format!("invalid params for {expected_method}: ");
        let detail = head.strip_prefix(&prefix)?;
        let fields = parse_standalone_extra_input_fields(detail)?;
        return Some(ValidationMismatch {
            peer_dialect: SessionDialect::Standalone,
            fields,
        });
    }

    None
}

/// Classify a pre-handler schema rejection and verify that every reported extra field was
/// actually sent as a top-level key in `sent_params`.
pub(crate) fn classify_pre_handler_mismatch_for_sent(
    err: &RpcErrorObject,
    expected_method: &str,
    sent_params: &Value,
) -> Option<ValidationMismatch> {
    let mismatch = classify_pre_handler_mismatch(err, expected_method)?;
    let sent_obj = sent_params.as_object()?;
    if !mismatch.fields.iter().all(|f| sent_obj.contains_key(f)) {
        return None;
    }
    Some(mismatch)
}

fn is_top_level_field_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_standalone_extra_input_fields(detail: &str) -> Option<Vec<String>> {
    if detail.is_empty() {
        return None;
    }
    let mut fields = Vec::new();
    for segment in detail.split("; ") {
        let field = segment.strip_suffix(": Extra inputs are not permitted")?;
        if !is_top_level_field_name(field) {
            return None;
        }
        if !fields.iter().any(|existing| existing == field) {
            fields.push(field.to_string());
        }
    }
    (!fields.is_empty()).then_some(fields)
}

/// Build standalone `session.create` parameters (`idempotency_key`, `source="gui"`, `reasoning_effort`).
pub(crate) fn build_standalone_session_create_params(
    request_id: Option<&str>,
    title: Option<&str>,
    profile: Option<&str>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
    defer_reasoning: bool,
) -> SessionCreatePlan {
    let mut params = json!({ "source": "gui" });
    if let Some(key) = request_id.map(str::trim).filter(|s| !s.is_empty()) {
        params["idempotency_key"] = Value::String(key.to_string());
    }
    for (k, v) in [("title", title), ("profile", profile), ("model", model)] {
        if let Some(clean) = v.map(str::trim).filter(|s| !s.is_empty()) {
            params[k] = Value::String(clean.to_string());
        }
    }
    let mut deferred_reasoning = None;
    if let Some(r) = reasoning_effort.map(str::trim).filter(|s| !s.is_empty()) {
        if defer_reasoning {
            deferred_reasoning = Some(r.to_string());
        } else {
            params["reasoning_effort"] = Value::String(r.to_string());
        }
    }
    SessionCreatePlan {
        params,
        deferred_reasoning,
    }
}

/// Compute a single bounded retry plan for `session.create` when Attempt 1 failed pre-handler.
#[allow(clippy::too_many_arguments)]
pub(crate) fn retry_plan_for_session_create_mismatch(
    initial_dialect: SessionDialect,
    initial_plan: &SessionCreatePlan,
    mismatch: &ValidationMismatch,
    runtime: Option<&RuntimeDescription>,
    request_id: Option<&str>,
    title: Option<&str>,
    profile: Option<&str>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Option<(SessionDialect, SessionCreatePlan)> {
    let sent_obj = initial_plan.params.as_object()?;
    if !mismatch.fields.iter().all(|f| sent_obj.contains_key(f)) {
        return None;
    }

    match (initial_dialect, mismatch.peer_dialect) {
        (SessionDialect::Canonical, SessionDialect::Standalone)
            if mismatch.has_any(&["request_id", "reasoning"]) =>
        {
            let defer = mismatch.has_any(&["reasoning_effort"]);
            let next = build_standalone_session_create_params(
                request_id,
                title,
                profile,
                model,
                reasoning_effort,
                defer,
            );
            (next.params != initial_plan.params).then_some((SessionDialect::Standalone, next))
        }
        (SessionDialect::Standalone, SessionDialect::Canonical)
            if mismatch.has_any(&["idempotency_key", "reasoning_effort"]) =>
        {
            let mut next = build_session_create_params(
                runtime,
                request_id,
                title,
                profile,
                model,
                reasoning_effort,
            );
            if mismatch.has_any(&["source"]) {
                next.params["source"] = Value::String("gui".to_string());
            }
            (next.params != initial_plan.params).then_some((SessionDialect::Canonical, next))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_plan_uses_idempotency_key_or_omits_blank_id() {
        let plan = build_standalone_session_create_params(
            Some(" uuid-42 "),
            Some(" Direct "),
            Some("yumeko"),
            Some("gpt-5"),
            Some("high"),
            false,
        );
        assert_eq!(
            plan.params,
            json!({
                "source": "gui", "idempotency_key": "uuid-42",
                "title": "Direct", "profile": "yumeko", "model": "gpt-5",
                "reasoning_effort": "high",
            })
        );
        assert!(plan.params.get("request_id").is_none());
        assert_eq!(plan.deferred_reasoning, None);

        for empty_id in [Some("   "), None] {
            let omitted = build_standalone_session_create_params(
                empty_id,
                Some("Untitled"),
                Some("yumeko"),
                Some("gpt-5"),
                None,
                false,
            );
            assert_eq!(
                omitted.params,
                json!({
                    "source": "gui", "title": "Untitled", "profile": "yumeko", "model": "gpt-5",
                })
            );
            assert!(omitted.params.get("idempotency_key").is_none());
            assert!(omitted.params.get("request_id").is_none());
        }
    }

    #[test]
    fn canonical_plan_omits_blank_id() {
        let plan = build_session_create_params(
            None,
            Some("   "),
            Some("Untitled"),
            Some("yumeko"),
            Some("gpt-5"),
            None,
        );
        assert_eq!(
            plan.params,
            json!({
                "source": "gui", "title": "Untitled", "profile": "yumeko", "model": "gpt-5",
            })
        );
        assert!(plan.params.get("request_id").is_none());
        assert!(plan.params.get("idempotency_key").is_none());
    }
}
