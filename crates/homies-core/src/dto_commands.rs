//! Typed UI commands (`CoreCommand`) and engine broadcast events (`CoreEvent`).

use homies_hermes::AgentEndpoint;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dto_views::{
    AppStateSnapshot, GatewaySaveOutcome, GatewayTestResult, GroupCreationProgress,
};

/// Specification for one bot member when creating a Multiplayer group chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMemberSpec {
    pub gateway_id: String,
    pub profile: String,
    pub handle: String,
    pub display_name: String,
}

/// One file the UI hands over with a message, as base64-encoded bytes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentInput {
    pub name: String,
    pub mime: String,
    pub data_base64: String,
}

impl std::fmt::Debug for AttachmentInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentInput")
            .field("name_len", &self.name.len())
            .field("mime", &self.mime)
            .field("data_base64_len", &self.data_base64.len())
            .finish()
    }
}

/// Commands dispatched by the UI/shell into `HomiesEngine::dispatch`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum CoreCommand {
    SetPasscode {
        passcode: String,
    },
    LockApp,
    UnlockWithPasscode {
        passcode: String,
    },
    RegisterGateway {
        endpoint: AgentEndpoint,
        #[serde(default)]
        secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cf_access_client_secret: Option<String>,
    },
    ImportConduitUri {
        uri: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gateway_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
    },
    AutoImportLocal,
    UpdateGateway {
        endpoint: AgentEndpoint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cf_access_client_secret: Option<String>,
        #[serde(default)]
        clear_secret: bool,
        #[serde(default)]
        clear_cf_access_secret: bool,
    },
    SetGatewayEnabled {
        gateway_id: String,
        enabled: bool,
    },
    TestGateway {
        endpoint: AgentEndpoint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        existing_gateway_id: Option<String>,
        #[serde(default)]
        secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cf_access_client_secret: Option<String>,
    },
    UpdateGatewaySecret {
        gateway_id: String,
        secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cf_access_client_secret: Option<String>,
    },
    RemoveGateway {
        gateway_id: String,
    },
    ConnectGateway {
        gateway_id: String,
    },
    DisconnectGateway {
        gateway_id: String,
    },
    RefreshAll,
    SetupGatewayMultiplayer {
        gateway_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        #[serde(default)]
        interrupt: bool,
    },
    LinkGateways {
        host_gateway_id: String,
        target_gateway_id: String,
        #[serde(default)]
        mark_own: bool,
    },
    SetGatewayLinkOwn {
        gateway_id: String,
        link_id: String,
        own: bool,
    },
    UnlinkGateway {
        gateway_id: String,
        link_id: String,
    },
    OpenConversation {
        conversation_id: String,
    },
    LoadMoreMessages {
        conversation_id: String,
    },
    CreateDirectChat {
        gateway_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_effort: Option<String>,
        /// Client-supplied idempotency key (`request_id`) for `session.create`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent_id: Option<String>,
    },
    SendMessage {
        conversation_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_effort: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentInput>,
        /// Client-supplied idempotency key (`submission_id` or `u-{intent_id}`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent_id: Option<String>,
    },
    /// Retry an open outbound intent (`DirectSend`, `GroupSend`, or `SessionCreate`).
    RetrySubmission {
        conversation_id: String,
        intent_id: String,
    },
    /// Cancel a queued prompt admission on a running 1:1 session.
    CancelQueuedPrompt {
        conversation_id: String,
        admission_id: String,
    },
    /// Read a cached attachment back as a data URL (answered with `CoreEvent::AttachmentRead`).
    ReadAttachment {
        path: String,
    },
    SetSessionConfig {
        conversation_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_effort: Option<String>,
    },
    StopConversation {
        conversation_id: String,
    },
    TogglePinConversation {
        conversation_id: String,
        is_pinned: bool,
    },
    ToggleArchiveConversation {
        conversation_id: String,
        is_archived: bool,
    },
    SetConversationDraft {
        conversation_id: String,
        text: String,
    },
    CreateGroup {
        name: String,
        host_gateway_id: String,
        members: Vec<GroupMemberSpec>,
        #[serde(default)]
        mark_own_fleet: bool,
    },
    RenameGroup {
        room_id: String,
        name: String,
    },
    DisbandGroup {
        room_id: String,
    },
    LeaveGroup {
        gateway_id: String,
        link_id: String,
        room_id: String,
    },
    AcceptGroupInvite {
        gateway_id: String,
        link_id: String,
        room_id: String,
        #[serde(default)]
        profiles: Vec<GroupMemberSpec>,
    },
    DeclineGroupInvite {
        gateway_id: String,
        link_id: String,
        room_id: String,
    },
    UpdateRoomMemberChoices {
        gateway_id: String,
        room_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        choices: Value,
    },
    RemoveGroupMember {
        room_id: String,
        member: String,
    },
    RespondWaiting {
        item_id: String,
        choice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer_text: Option<String>,
    },
    ListSubagents {
        gateway_id: String,
    },
    TailSubagent {
        gateway_id: String,
        subagent_id: String,
    },
    UpdateProfilePersona {
        gateway_id: String,
        profile: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        soul: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        avatar_data_url: Option<String>,
        #[serde(default)]
        clear_avatar: bool,
    },
    SteerSubagent {
        gateway_id: String,
        subagent_id: String,
        message: String,
    },
    InterruptSubagent {
        gateway_id: String,
        subagent_id: String,
    },
    PollCallRings {
        gateway_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<f64>,
    },
    AnswerConduitCall {
        gateway_id: String,
        call_id: String,
        #[serde(default)]
        session_ids: Vec<String>,
        hold_s: u64,
    },
    DeclineConduitCall {
        gateway_id: String,
        call_id: String,
        #[serde(default)]
        session_ids: Vec<String>,
        outcome: String,
        title: String,
        reason: String,
        age_s: f64,
    },
    RequestConduitCall {
        conversation_id: String,
        reason: String,
    },
    TestConduitCall {
        gateway_id: String,
    },
}

/// Typed events emitted by `HomiesEngine` to Tauri IPC / frontend listeners.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CoreEvent {
    StateUpdated {
        snapshot: Box<AppStateSnapshot>,
    },
    GroupCreationUpdated {
        progress: GroupCreationProgress,
    },
    SubagentTailReceived {
        gateway_id: String,
        subagent_id: String,
        tail: Value,
    },
    ToastNotice {
        level: String,
        message: String,
    },
    IndexSalvaged {
        path: String,
        reason: String,
    },
    CallRingsReceived {
        gateway_id: String,
        rings: Value,
        now: f64,
        paired: bool,
    },
    CallStateChanged {
        gateway_id: String,
        call_id: String,
        state: String,
    },
    AttachmentRead {
        path: String,
        mime: String,
        data_url: String,
    },
    GatewayTested {
        result: GatewayTestResult,
    },
    GatewaySaved {
        outcome: GatewaySaveOutcome,
    },
}
