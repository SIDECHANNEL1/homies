//! Typed gateway events, handshake payloads, interactive prompts, and fleet DTOs.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{HermesError, Result};
use crate::prompt_rpc::TurnReceipt;
use crate::protocol::{RpcId, RpcNotification, RpcRequest, RpcResponse};

/// Payload delivered in the initial `gateway.ready` notification.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GatewayReadyPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_epoch: Option<String>,
    #[serde(default)]
    pub session_authority: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Client capability advertisement sent immediately after `gateway.ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientCapabilities {
    pub server_requests: bool,
}

/// Classification for interactive `srq-<n>` server requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerPromptKind {
    Approval,
    Clarify,
    Sudo,
    Secret,
    Other(String),
}

impl ServerPromptKind {
    /// Map a method name or `kind` string onto a typed prompt variant.
    pub fn from_name(raw: &str) -> Self {
        let normalized = raw.trim().to_ascii_lowercase();
        let leaf = normalized.rsplit('.').next().unwrap_or(&normalized);
        match leaf {
            "approval" | "approve" => Self::Approval,
            "clarify" | "clarification" => Self::Clarify,
            "sudo" => Self::Sudo,
            "secret" => Self::Secret,
            _ => Self::Other(raw.to_string()),
        }
    }
}

/// Interactive server-to-client request (`srq-<n>`) awaiting user input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerPromptRequest {
    pub id: String,
    pub kind: ServerPromptKind,
    pub prompt: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub metadata: Value,
}

/// Client reply to an interactive `srq-<n>` server request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerPromptResponse {
    pub id: String,
    pub result: Value,
}

impl ServerPromptResponse {
    /// Create a response matching the given server request ID.
    pub fn new(id: impl Into<String>, result: Value) -> Self {
        Self {
            id: id.into(),
            result,
        }
    }

    /// Convert into a JSON-RPC 2.0 response frame carrying the matching `srq-<n>` ID.
    pub fn to_rpc_response(&self) -> RpcResponse {
        RpcResponse::ok(RpcId::String(self.id.clone()), self.result.clone())
    }

    /// Serialize as a single NDJSON JSON-RPC 2.0 response line.
    pub fn to_ndjson_line(&self) -> Result<String> {
        self.to_rpc_response().to_ndjson_line()
    }
}

/// Typed streaming and lifecycle events emitted by a `GatewayConnection`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GatewayEvent {
    Ready(GatewayReadyPayload),
    MessageStart {
        /// The run this turn belongs to, when the gateway names one.
        #[serde(default)]
        run_id: Option<String>,
        session_id: Option<String>,
        display_kind: Option<String>,
        text: Option<String>,
    },
    MessageDelta {
        run_id: Option<String>,
        session_id: Option<String>,
        text: String,
        segment_break: bool,
    },
    ThinkingDelta {
        run_id: Option<String>,
        session_id: Option<String>,
        text: String,
    },
    MessageInterim {
        session_id: Option<String>,
        text: String,
        already_streamed: bool,
    },
    MessageComplete {
        session_id: Option<String>,
        text: String,
        reasoning: Option<String>,
        status: String,
        error: Option<String>,
        #[serde(default)]
        receipt: TurnReceipt,
    },
    ToolCall {
        run_id: Option<String>,
        session_id: Option<String>,
        call_id: String,
        name: String,
        arguments: Value,
    },
    ToolProgress {
        session_id: Option<String>,
        call_id: String,
        name: String,
        message: Option<String>,
        percent: Option<f64>,
    },
    ToolResult {
        run_id: Option<String>,
        session_id: Option<String>,
        call_id: String,
        name: String,
        output: Value,
        is_error: bool,
    },
    StatusUpdate {
        session_id: Option<String>,
        kind: Option<String>,
        text: String,
    },
    SessionTitle {
        session_id: Option<String>,
        title: String,
    },
    SessionsChanged,
    RunStatus {
        run_id: String,
        status: String,
        detail: Option<String>,
    },
    ServerRequest(ServerPromptRequest),
    RequestCancelled {
        request_id: String,
        reason: Option<String>,
    },
    ReplayGap {
        replay_epoch: Option<String>,
        latest_seq: Option<i64>,
    },
    RawNotification {
        method: String,
        params: Value,
    },
}

/// Profile metadata returned by `profiles.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub has_avatar: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_meta: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_meta_revisions: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Treat an explicit JSON `null` like a missing field.
fn null_as_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Cursor-paginated transcript slice returned by `session.transcript`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TranscriptPage {
    #[serde(default, alias = "messages")]
    pub items: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub has_more: bool,
}

/// Subagent status record returned by `subagent.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Convert a JSON-RPC notification into a typed `GatewayEvent`.
///
/// Unwraps both canonical `{method: "event", params: {type, session_id, payload, ...}}`
/// envelopes and direct legacy notification methods.
pub fn notification_to_event(notif: RpcNotification) -> Result<GatewayEvent> {
    let raw_params = notif.params.unwrap_or(Value::Null);
    if notif.method == "event" {
        let Some(event_type) = str_field(&raw_params, &["type"]) else {
            return Ok(GatewayEvent::RawNotification {
                method: notif.method,
                params: raw_params,
            });
        };
        let outer_sid = str_field(&raw_params, &["session_id"]);
        let payload = raw_params.get("payload").cloned().unwrap_or(Value::Null);
        return convert_typed_event(&event_type, payload, outer_sid, Some(raw_params));
    }

    let outer_sid = str_field(&raw_params, &["session_id"]);
    convert_typed_event(&notif.method, raw_params, outer_sid, None)
}

fn convert_typed_event(
    event_type: &str,
    payload: Value,
    outer_sid: Option<String>,
    raw_envelope: Option<Value>,
) -> Result<GatewayEvent> {
    let session_id = outer_sid.or_else(|| str_field(&payload, &["session_id"]));
    match event_type {
        "gateway.ready" => {
            let ready: GatewayReadyPayload = if payload.is_null() {
                GatewayReadyPayload::default()
            } else {
                serde_json::from_value(payload).map_err(|err| {
                    HermesError::Protocol(format!("invalid gateway.ready payload: {err}"))
                })?
            };
            Ok(GatewayEvent::Ready(ready))
        }
        "message.start" => Ok(GatewayEvent::MessageStart {
            run_id: str_field(&payload, &["run_id"]),
            session_id,
            display_kind: str_field(&payload, &["display_kind"]),
            text: str_field(&payload, &["text", "display_text"]),
        }),
        "message.delta" => {
            let maybe_text = str_field(&payload, &["text", "delta"]);
            let segment_break =
                payload.get("text").is_some_and(Value::is_null) && maybe_text.is_none();
            Ok(GatewayEvent::MessageDelta {
                run_id: str_field(&payload, &["run_id"]),
                session_id,
                text: maybe_text.unwrap_or_default(),
                segment_break,
            })
        }
        "thinking.delta" | "reasoning.delta" => Ok(GatewayEvent::ThinkingDelta {
            run_id: str_field(&payload, &["run_id"]),
            session_id,
            text: str_field(&payload, &["text", "delta"]).unwrap_or_default(),
        }),
        "message.interim" => Ok(GatewayEvent::MessageInterim {
            session_id,
            text: str_field(&payload, &["text"]).unwrap_or_default(),
            already_streamed: payload
                .get("already_streamed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        "message.complete" => Ok(GatewayEvent::MessageComplete {
            session_id,
            text: str_field(&payload, &["text"]).unwrap_or_default(),
            reasoning: str_field(&payload, &["reasoning"]),
            status: str_field(&payload, &["status"]).unwrap_or_else(|| "complete".to_string()),
            error: diagnostic(&payload, &["error", "failure_reason"]),
            receipt: TurnReceipt::from_event(&payload, raw_envelope.as_ref()),
        }),
        "tool.call" | "tool.start" => Ok(GatewayEvent::ToolCall {
            run_id: str_field(&payload, &["run_id"]),
            session_id,
            call_id: str_field(&payload, &["call_id", "tool_id", "id"]).unwrap_or_default(),
            name: str_field(&payload, &["name", "tool"]).unwrap_or_default(),
            arguments: payload
                .get("arguments")
                .or_else(|| payload.get("args"))
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new())),
        }),
        "tool.progress" => Ok(GatewayEvent::ToolProgress {
            session_id,
            call_id: str_field(&payload, &["call_id", "tool_id", "id"]).unwrap_or_default(),
            name: str_field(&payload, &["name", "tool"]).unwrap_or_default(),
            message: str_field(&payload, &["message"]),
            percent: payload.get("percent").and_then(Value::as_f64),
        }),
        "tool.result" | "tool.complete" => Ok(GatewayEvent::ToolResult {
            run_id: str_field(&payload, &["run_id"]),
            session_id,
            call_id: str_field(&payload, &["call_id", "tool_id", "id"]).unwrap_or_default(),
            name: str_field(&payload, &["name", "tool"]).unwrap_or_default(),
            output: payload
                .get("output")
                .or_else(|| payload.get("result"))
                .or_else(|| payload.get("summary"))
                .cloned()
                .unwrap_or(Value::Null),
            is_error: payload
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }),
        "status.update" => Ok(GatewayEvent::StatusUpdate {
            session_id,
            kind: str_field(&payload, &["kind"]),
            text: str_field(&payload, &["text"]).unwrap_or_default(),
        }),
        "session.title" => Ok(GatewayEvent::SessionTitle {
            session_id,
            title: str_field(&payload, &["title"]).unwrap_or_default(),
        }),
        "sessions.changed" => Ok(GatewayEvent::SessionsChanged),
        "run.status" | "run.started" | "run.completed" | "run.failed" | "run.cancelled"
        | "run.canceled" | "run.interrupted" => {
            let fallback_status = event_type
                .strip_prefix("run.")
                .unwrap_or("unknown")
                .to_string();
            Ok(GatewayEvent::RunStatus {
                run_id: str_field(&payload, &["run_id", "id"]).unwrap_or_default(),
                status: str_field(&payload, &["status"]).unwrap_or(fallback_status),
                detail: diagnostic(&payload, &["detail", "error", "failure_reason", "message"]),
            })
        }
        "request.cancel" | "approval.cancelled" => Ok(GatewayEvent::RequestCancelled {
            request_id: str_field(&payload, &["request_id", "prompt_id", "id"]).unwrap_or_default(),
            reason: str_field(&payload, &["reason", "message"]),
        }),
        "session.replay_gap" => Ok(GatewayEvent::ReplayGap {
            replay_epoch: str_field(&payload, &["replay_epoch"]),
            latest_seq: payload.get("latest_seq").and_then(Value::as_i64),
        }),
        _ => Ok(GatewayEvent::RawNotification {
            method: event_type.to_string(),
            params: raw_envelope.unwrap_or(payload),
        }),
    }
}

/// Convert an incoming `srq-<n>` JSON-RPC request into a `GatewayEvent::ServerRequest`.
pub fn server_request_to_event(req: RpcRequest) -> GatewayEvent {
    let params = req.params.unwrap_or_else(|| Value::Object(Map::new()));
    let kind_source = str_field(&params, &["kind", "type"]).unwrap_or(req.method);
    let prompt =
        str_field(&params, &["prompt", "message", "question", "description"]).unwrap_or_default();
    let options = extract_options(&params);
    GatewayEvent::ServerRequest(ServerPromptRequest {
        id: req.id.to_key(),
        kind: ServerPromptKind::from_name(&kind_source),
        prompt,
        options,
        metadata: params,
    })
}

// Only diagnostics discard whitespace. Stream deltas must remain byte-for-byte intact.
fn diagnostic(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| value.get(*key)?.as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

fn str_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str).map(str::to_string))
}

fn extract_options(value: &Value) -> Vec<String> {
    let items = value
        .get("options")
        .or_else(|| value.get("choices"))
        .and_then(Value::as_array);
    let Some(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            item.as_str()
                .map(str::to_string)
                .or_else(|| str_field(item, &["label", "value", "id"]))
        })
        .collect()
}
