//! Direct Hermes Agent `hermes-gateway-v1` WebSocket JSON-RPC 2.0 & Conduit plugin client.

pub mod auth;
mod calls_api;
pub mod client;
pub mod conduit_api;
pub mod conduit_types;
pub mod endpoint_url;
pub mod error;
pub mod events;
pub mod groups_rpc;
pub mod groups_types;
mod interactive_rpc;
mod io_loop;
mod profiles_rpc;
pub mod prompt_rpc;
pub mod protocol;
pub mod registry;
mod rpc_compat;
pub mod runtime_rpc;
mod session_list_rpc;
pub mod session_rpc;
pub mod session_types;
pub mod ticket;

pub use auth::{AuthSessionInfo, GatewayCredentials, GatewayHttpClient, WsAuth};
pub use client::{GatewayClient, GatewayConfig, GatewayConnection};
pub use conduit_api::identity::{
    parse_memory_context_blocks, MemoryContextResponse, ParsedMemoryContext, PersonalityResponse,
};
pub use conduit_types::{
    ConduitCapabilities, ConduitLink, ConduitLinkInvite, CreateLinkInviteResponse,
    DraftMemberInput, LinksResponse, OwnBotEntry, OwnBotsLinkEntry, OwnBotsResponse,
    RoomApprovalItem, RoomCopy, RoomCopyLogResponse, RoomCopyState, RoomDraft, RoomInvite,
    RoomsIdentity, RoomsSetupState, WaitingItemRaw, WaitingResponse,
};
pub use endpoint_url::{
    canonical_endpoint_destination, parse_conduit_connect_uri_with_mode, redact_sensitive_error,
    validate_base_http_url,
};
pub use error::{HermesError, Result};
pub use events::{
    notification_to_event, server_request_to_event, ClientCapabilities, GatewayEvent,
    GatewayReadyPayload, ProfileInfo, ServerPromptKind, ServerPromptRequest, ServerPromptResponse,
    SubagentInfo, TranscriptPage,
};
pub use groups_types::{
    GroupsCapabilitiesResult, GroupsListResult, GroupsLogResult, GroupsSendResult,
    GroupsStateResult, PeerRouteStatus, Room, RoomActor, RoomAuthority, RoomDriverStatus,
    RoomEvent, RoomMember, RoomMemberActivity, RoomMemberInput,
};
pub use prompt_rpc::{
    build_prompt_submit_params, PromptAdmission, PromptAttachment, PromptOutcome, PromptReceipt,
    PromptSubmitRequest, TurnReceipt, DESKTOP_SURFACE,
};
pub use protocol::{
    parse_ndjson_frames, parse_ndjson_line, IncomingFrame, RpcErrorObject, RpcId, RpcNotification,
    RpcRequest, RpcResponse, GATEWAY_SUBPROTOCOL, GATEWAY_TICKET_SUBPROTOCOL_PREFIX,
    JSONRPC_VERSION, MAX_TRANSCRIPT_PAGE_BYTES,
};
pub use registry::{
    parse_conduit_connect_uri, AgentEndpoint, FleetRegistry, GatewayAuthMode, ParsedConduitUri,
};
pub use runtime_rpc::RuntimeDescription;
pub use session_rpc::{
    build_session_create_params, build_session_interrupt_params, ActiveSessionRow,
    GatewayModelOptions, GatewayModelProvider, ModelCapability, SessionCreatePlan, SessionListRow,
    CANONICAL_SESSION_LIST_MAX_LIMIT,
};
pub use ticket::{
    build_cookie_http_client, build_http_client, ensure_rustls_provider, mint_gateway_ticket,
    probe_gateway_health, HealthProbeStatus, TicketResponse, CONDUIT_CLIENT_HEADER,
    CONDUIT_PLATFORM_HEADER, SESSION_TOKEN_HEADER,
};

#[cfg(test)]
mod registry_security_test;
#[cfg(test)]
mod strict_compat_ws_test;
