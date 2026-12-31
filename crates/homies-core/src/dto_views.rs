//! Immutable UI-facing view DTOs for the unified multi-gateway Conduit console.

use std::collections::BTreeMap;

use homies_hermes::{
    ConduitLink, GatewayAuthMode, GatewayModelProvider, ProfileInfo, SubagentInfo,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationKind {
    Direct,
    Group,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomTransportKind {
    HostRpc,
    MemberCopy,
    DraftOnly,
    InvitePending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedRoomMember {
    pub member_id: String,
    pub handle: String,
    pub display_name: String,
    pub profile: Option<String>,
    pub gateway_id: Option<String>,
    pub gateway_label: Option<String>,
    pub is_host_member: bool,
    pub is_own_gateway: bool,
    pub status: String,
    pub activity_status: Option<String>,
    pub takes_part: Option<String>,
    pub tools_tier: Option<String>,
    pub daily_limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedConversationSummary {
    pub id: String,
    pub kind: ConversationKind,
    pub title: String,
    pub gateway_id: String,
    pub gateway_labels: Vec<String>,
    pub participating_gateway_ids: Vec<String>,
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    pub session_id: Option<String>,
    pub room_id: Option<String>,
    pub authority_gateway_id: Option<String>,
    pub transport: Option<RoomTransportKind>,
    pub subject_mismatch_notice: Option<String>,
    pub is_own_fleet: bool,
    pub member_count: usize,
    pub members: Vec<UnifiedRoomMember>,
    pub working: bool,
    pub blocked: bool,
    pub live_status_label: Option<String>,
    pub last_message_preview: Option<String>,
    pub last_message_date: Option<i64>,
    pub unread_count: u32,
    pub waiting_count: u32,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub draft_text: Option<String>,
    pub latest_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolEventView {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    pub is_error: bool,
    pub completed: bool,
}

/// One file attached to a message, addressed by a path on the machine that stored it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentView {
    pub path: String,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Optional inline image URL (data URL) for immediate display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Structured failure metadata for a persisted `display_kind = "failed_turn"` row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFailureView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_retryable: Option<bool>,
    #[serde(default)]
    pub partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UnifiedMessage {
    pub id: String,
    pub conversation_id: String,
    pub seq: i64,
    pub role: String,
    pub sender_name: String,
    pub sender_handle: Option<String>,
    pub sender_gateway_label: Option<String>,
    pub is_outgoing: bool,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub tool_events: Vec<ToolEventView>,
    pub timestamp: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_status: Option<String>,
    pub event_kind: String,
    /// Client idempotency key of the `prompt.submit` call that produced this row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Gateway admission receipt id for an accepted submission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_id: Option<String>,
    #[serde(default)]
    pub attachments: Vec<AttachmentView>,
    /// Structured failure metadata when a persisted row represents a failed turn rather than prose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<TurnFailureView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingItemKind {
    Approval,
    Clarify,
    RoomApproval,
    RoomRetry,
    RoomDiscard,
    RoomInvite,
    Sudo,
    Secret,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitingItemView {
    pub id: String,
    pub kind: WaitingItemKind,
    pub gateway_id: String,
    pub gateway_label: String,
    pub conversation_id: Option<String>,
    pub room_id: Option<String>,
    pub session_id: Option<String>,
    pub agent_label: String,
    pub title: String,
    pub detail: String,
    pub command: Option<String>,
    pub options: Vec<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatewayView {
    pub gateway_id: String,
    /// Hermes backend identity from `runtime.describe`; aliases of one backend share it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    pub display_name: String,
    pub base_http_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
    pub auth_mode: GatewayAuthMode,
    pub username: Option<String>,
    pub role_tag: Option<String>,
    pub accent_color: Option<String>,
    pub cf_access_client_id: Option<String>,
    #[serde(default)]
    pub has_stored_secret: bool,
    #[serde(default)]
    pub has_cf_access_secret: bool,
    pub enabled: bool,
    pub connected: bool,
    pub connecting: bool,
    #[serde(default)]
    pub loopback: bool,
    pub server_version: Option<String>,
    pub authenticated_user: Option<String>,
    pub authority_gateway_id: Option<String>,
    pub conduit_plugin_available: bool,
    pub rooms_supported: bool,
    pub rooms_setup_ready: bool,
    pub identity_words: Vec<String>,
    pub profiles: Vec<ProfileInfo>,
    #[serde(default)]
    pub profile_avatars: BTreeMap<String, String>,
    #[serde(default)]
    pub model_providers: Vec<GatewayModelProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_provider: Option<String>,
    pub seatable_profiles: Vec<String>,
    pub links: Vec<ConduitLink>,
    pub direct_chat_count: usize,
    pub group_count: usize,
    pub waiting_count: usize,
    pub last_error: Option<String>,
}

/// Non-persisting gateway connection test outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayTestResult {
    pub endpoint_id: String,
    pub base_http_url: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authenticated_user: Option<String>,
    pub conduit_plugin_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    pub latency_ms: u64,
    pub message: String,
}

/// Distinct save vs connection outcome emitted after gateway configuration updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewaySaveOutcome {
    pub gateway_id: String,
    pub saved: bool,
    pub connection_attempted: bool,
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupCreationProgress {
    pub in_progress: bool,
    pub step: String,
    pub detail: Option<String>,
    pub error: Option<String>,
    pub created_room_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetHealth {
    pub connected_gateways: usize,
    pub total_gateways: usize,
    pub active_groups: usize,
    pub pending_waiting: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppStateSnapshot {
    pub locked: bool,
    pub gateways: Vec<GatewayView>,
    pub conversations: Vec<UnifiedConversationSummary>,
    pub open_conversation_id: Option<String>,
    pub open_messages: Vec<UnifiedMessage>,
    pub open_has_more: bool,
    pub open_streaming_thinking: String,
    pub open_streaming_text: String,
    pub open_tool_events: Vec<ToolEventView>,
    pub open_subagents: Vec<SubagentInfo>,
    pub waiting_items: Vec<WaitingItemView>,
    pub group_creation: GroupCreationProgress,
    pub health: FleetHealth,
    pub salvaged_from_corruption: bool,
}
