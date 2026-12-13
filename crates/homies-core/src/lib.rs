//! UI-agnostic multi-gateway Hermes Conduit domain engine and encrypted store.

mod attachments;
pub mod auto_import;
mod auto_import_parsers;
mod direct_waiting;
pub mod dto;
mod dto_commands;
mod dto_commands_debug;
mod dto_views;
pub mod engine;
mod engine_config;
mod engine_gateway_actions;
mod engine_gateway_ops;
mod engine_gateways;
mod engine_groups;
mod engine_history;
pub mod engine_identity;
mod engine_messaging;
mod engine_messaging_intents;
mod engine_messaging_reconcile;
mod engine_reconnect;
mod engine_room_sync;
mod engine_sync;
mod engine_turn_reconcile;
mod engine_waiting;
mod engine_ws_events;
pub mod error;
mod gateway_credentials;
pub mod group_orchestrator;
mod history_failure;
mod history_parse;
mod instance_identity;
mod message_merge;
pub mod room_aggregator;
mod room_waiting;
/// Cross-surface 1:1 session discovery across `stored` and `live` scopes.
pub mod session_discovery;
mod session_discovery_http;
pub mod state;
mod state_views;
pub mod store;
pub mod store_intents;
mod turn_complete;
/// Authoritative direct-chat turn state reconciliation across replay and receipts.
pub mod turn_reconcile;
mod waiting_answers;

pub use homies_hermes;
pub use homies_security;

pub use direct_waiting::server_request_to_waiting_item;
pub use dto::{
    AppStateSnapshot, AttachmentInput, AttachmentView, ConversationKind, CoreCommand, CoreEvent,
    FleetHealth, GatewaySaveOutcome, GatewayTestResult, GatewayView, GroupCreationProgress,
    GroupMemberSpec, RoomTransportKind, ToolEventView, UnifiedConversationSummary, UnifiedMessage,
    UnifiedRoomMember, WaitingItemKind, WaitingItemView,
};
pub use engine::HomiesEngine;
pub use engine_identity::{IdentityFileKind, IdentityFileReadResult, IdentityFileWriteResult};
pub use engine_reconnect::{reconnect_backoff_delay, RECONNECT_BACKOFF_MS};
pub use error::{CoreError, CoreResult};
pub use room_aggregator::{aggregate_rooms, GatewayRawSnapshot, UnifiedRoomState};
pub use session_discovery::{
    discover_gateway_sessions, durable_session_id, merge_discovered_sessions,
    resolve_session_title, DiscoveredSession,
};
pub use state::{AppState, DirectChatRecord, GatewayRuntimeState};
pub use store::{ConversationPref, LocalIndexStore};
pub use store_intents::{
    OutboundIntent, OutboundIntentKind, OutboundIntentPayload, OutboundIntentStatus,
};
pub use turn_reconcile::{
    parse_replay_events, reconcile_direct_turn, AuthoritativeTurnState, TurnReconcileResult,
};

#[cfg(test)]
mod compat_history_test;
#[cfg(test)]
mod gateway_security_test;
