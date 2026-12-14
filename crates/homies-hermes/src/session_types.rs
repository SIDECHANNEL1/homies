//! Typed DTOs for Hermes `session.list`, `session.active_list`, and `model.options` responses.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Session list row returned by canonical `session.list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionListRow {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub started_at: Option<f64>,
    #[serde(default)]
    pub message_count: u64,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub resolved_id: Option<String>,
    #[serde(default)]
    pub root_title: Option<String>,
}

impl SessionListRow {
    /// Returns the non-empty stored or runtime identifier returned by either canonical or legacy gateways.
    pub fn effective_id(&self) -> &str {
        if !self.session_id.is_empty() {
            &self.session_id
        } else {
            &self.id
        }
    }
}

/// Live runtime session row returned by standalone `session.active_list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveSessionRow {
    /// Ephemeral runtime session identifier.
    #[serde(default)]
    pub id: String,
    /// Fallback runtime session identifier if supplied under `session_id`.
    #[serde(default)]
    pub session_id: String,
    /// Durable stored session key (`session_key`), when assigned.
    #[serde(default)]
    pub session_key: Option<String>,
    /// Optional canonical durable alias if supplied under `resolved_id`.
    #[serde(default)]
    pub resolved_id: Option<String>,
    /// Lifecycle status (`working`, `streaming`, `waiting`, `starting`, `idle`, `resuming`).
    #[serde(default)]
    pub status: Option<String>,
    /// Explicit running boolean when supplied alongside or instead of `status`.
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub root_title: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub started_at: Option<f64>,
    #[serde(default)]
    pub message_count: u64,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
}

impl ActiveSessionRow {
    /// Return the live runtime identifier (`id`, falling back to `session_id`).
    pub fn runtime_id(&self) -> &str {
        let primary = self.id.trim();
        if !primary.is_empty() {
            primary
        } else {
            self.session_id.trim()
        }
    }

    /// Return the durable session key (`session_key`, `resolved_id`, or `runtime_id`).
    pub fn durable_id(&self) -> &str {
        self.session_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.resolved_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| self.runtime_id())
    }

    /// True when `status` or `running` indicates an active turn (`working`, `streaming`,
    /// `waiting`, `starting`, `resuming`).
    pub fn is_running(&self) -> bool {
        let from_status = self
            .status
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        let status_active = matches!(
            from_status.as_deref(),
            Some(
                "working"
                    | "streaming"
                    | "waiting"
                    | "starting"
                    | "resuming"
                    | "running"
                    | "active"
            )
        );
        self.running.unwrap_or(false) || status_active
    }

    /// Project onto [`SessionListRow`], preserving the runtime `id` (`effective_id`) and
    /// durable `session_key` (`resolved_id`) so alias promotion and live routing both work.
    pub fn into_session_list_row(self) -> SessionListRow {
        let rt = self.runtime_id().to_string();
        let durable = self
            .session_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.resolved_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_string);
        let running = self.is_running();
        let primary_sid = if !rt.is_empty() {
            rt.clone()
        } else {
            durable.clone().unwrap_or_default()
        };
        SessionListRow {
            session_id: primary_sid,
            id: rt,
            title: self.title,
            preview: self.preview,
            source: self.source,
            started_at: self.started_at,
            message_count: self.message_count,
            running,
            model: self.model,
            resolved_id: durable,
            root_title: self.root_title,
        }
    }
}

/// Model capability flags exposed by Hermes `model.options`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapability {
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub fast: bool,
}

/// Provider catalog row returned by Hermes `model.options`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayModelProvider {
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_current: bool,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub capabilities: HashMap<String, ModelCapability>,
}

/// Live model & provider catalog returned by Hermes `model.options`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayModelOptions {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub providers: Vec<GatewayModelProvider>,
}
