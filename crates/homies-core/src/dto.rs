//! Public wire DTOs, commands, and events shared between `homies-core` and Tauri IPC.

pub use crate::dto_commands::{AttachmentInput, CoreCommand, CoreEvent, GroupMemberSpec};
pub use crate::dto_views::{
    AppStateSnapshot, AttachmentView, ConversationKind, FleetHealth, GatewaySaveOutcome,
    GatewayTestResult, GatewayView, GroupCreationProgress, RoomTransportKind, ToolEventView,
    UnifiedConversationSummary, UnifiedMessage, UnifiedRoomMember, WaitingItemKind,
    WaitingItemView,
};
