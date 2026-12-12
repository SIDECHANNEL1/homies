//! Gateway and conversation summary view projection helpers for `AppState`.

use std::collections::BTreeSet;

use homies_hermes::AgentEndpoint;

use crate::dto_views::{
    ConversationKind, GatewayView, UnifiedConversationSummary, WaitingItemView,
};
use crate::instance_identity::same_backend;
use crate::room_aggregator::UnifiedRoomState;
use crate::state::{AppState, DirectChatRecord, GatewayRuntimeState};

fn direct_participating_gateway_ids(chat: &DirectChatRecord, state: &AppState) -> Vec<String> {
    let mut ids: BTreeSet<String> = state
        .gateways
        .keys()
        .filter(|id| same_backend(&state.gateways, id, &chat.gateway_id))
        .cloned()
        .collect();
    ids.insert(chat.gateway_id.clone());
    ids.into_iter().collect()
}

/// Build a `UnifiedConversationSummary` for one 1:1 direct chat.
pub(crate) fn build_direct_summary(
    chat: &DirectChatRecord,
    gw_label: String,
    state: &AppState,
) -> UnifiedConversationSummary {
    let pref = state.prefs.get(&chat.conversation_id);
    let wait_count = state
        .waiting_items
        .iter()
        .filter(|w| w.conversation_id.as_deref() == Some(&chat.conversation_id))
        .count() as u32;
    let preview = chat
        .last_preview
        .clone()
        .or_else(|| chat.messages.last().map(|m| m.text.clone()));
    let participating_gateway_ids = direct_participating_gateway_ids(chat, state);

    UnifiedConversationSummary {
        id: chat.conversation_id.clone(),
        kind: ConversationKind::Direct,
        title: chat.title.clone(),
        gateway_id: chat.gateway_id.clone(),
        gateway_labels: vec![gw_label],
        participating_gateway_ids,
        profile: chat.profile.clone(),
        model: chat.model.clone(),
        provider: chat.provider.clone(),
        reasoning_effort: chat.reasoning_effort.clone(),
        session_id: Some(chat.session_id.clone()),
        room_id: None,
        authority_gateway_id: None,
        transport: None,
        subject_mismatch_notice: None,
        is_own_fleet: true,
        member_count: 1,
        members: Vec::new(),
        working: chat.running || !chat.streaming_text.is_empty(),
        blocked: wait_count > 0,
        live_status_label: if chat.running {
            Some("RUNNING".to_string())
        } else {
            None
        },
        last_message_preview: preview,
        last_message_date: Some(chat.updated_at),
        unread_count: 0,
        waiting_count: wait_count,
        is_pinned: pref.is_some_and(|p| p.is_pinned),
        is_archived: pref.is_some_and(|p| p.is_archived),
        draft_text: state.drafts_text.get(&chat.conversation_id).cloned(),
        latest_seq: chat.messages.len() as i64,
    }
}

/// Build a `UnifiedConversationSummary` for one Multiplayer group room.
pub(crate) fn build_room_summary(
    room: &UnifiedRoomState,
    state: &AppState,
) -> UnifiedConversationSummary {
    let conv_id = format!("room:{}", room.room_id);
    let pref = state.prefs.get(&conv_id);
    let wait_count = state
        .waiting_items
        .iter()
        .filter(|w| w.room_id.as_deref() == Some(&room.room_id))
        .count() as u32;
    let msgs = state.room_messages.get(&conv_id);
    let last_msg = msgs.and_then(|list| list.last());
    let preview = last_msg.map(|m| {
        if let Some(handle) = &m.sender_handle {
            format!("@{handle}: {}", m.text)
        } else {
            m.text.clone()
        }
    });

    UnifiedConversationSummary {
        id: conv_id.clone(),
        kind: ConversationKind::Group,
        title: room.name.clone(),
        gateway_id: room.primary_gateway_id.clone(),
        gateway_labels: room.gateway_labels.clone(),
        participating_gateway_ids: room.participating_gateway_ids.clone(),
        profile: None,
        model: None,
        provider: None,
        reasoning_effort: None,
        session_id: None,
        room_id: Some(room.room_id.clone()),
        authority_gateway_id: room.authority_gateway_id.clone(),
        transport: Some(room.transport),
        subject_mismatch_notice: room.subject_mismatch_notice.clone(),
        is_own_fleet: room.is_own_fleet,
        member_count: room.members.len(),
        members: room.members.clone(),
        working: room.working,
        blocked: room.blocked || wait_count > 0,
        live_status_label: if room.working {
            Some("WORKING".to_string())
        } else if wait_count > 0 {
            Some("WAITING".to_string())
        } else {
            None
        },
        last_message_preview: preview,
        last_message_date: Some(last_msg.map(|m| m.timestamp).unwrap_or(room.updated_at)),
        unread_count: 0,
        waiting_count: wait_count,
        is_pinned: pref.is_some_and(|p| p.is_pinned),
        is_archived: pref.is_some_and(|p| p.is_archived),
        draft_text: state.drafts_text.get(&conv_id).cloned(),
        latest_seq: room.latest_seq,
    }
}

pub(crate) fn build_gateway_view(
    ep: &AgentEndpoint,
    rt: Option<&GatewayRuntimeState>,
    conversations: &[UnifiedConversationSummary],
    waiting: &[WaitingItemView],
) -> GatewayView {
    let direct_chat_count = conversations
        .iter()
        .filter(|c| c.kind == ConversationKind::Direct && c.gateway_id == ep.id)
        .count();
    let group_count = conversations
        .iter()
        .filter(|c| {
            c.kind == ConversationKind::Group
                && c.participating_gateway_ids.iter().any(|id| id == &ep.id)
        })
        .count();
    let waiting_count = waiting.iter().filter(|w| w.gateway_id == ep.id).count();

    GatewayView {
        gateway_id: ep.id.clone(),
        instance_id: rt.and_then(|g| {
            g.instance_id
                .clone()
                .or_else(|| g.last_known_instance_id.clone())
        }),
        display_name: ep.display_name.clone(),
        base_http_url: ep.base_http_url.clone(),
        auth_mode: ep.auth_mode,
        username: ep.username.clone(),
        role_tag: ep.role_tag.clone(),
        accent_color: ep.accent_color.clone(),
        cf_access_client_id: ep.cf_access_client_id.clone(),
        enabled: ep.enabled,
        connected: rt.is_some_and(|g| g.connected),
        connecting: rt.is_some_and(|g| g.connecting),
        server_version: rt.and_then(|g| g.server_version.clone()),
        authenticated_user: rt.and_then(|g| g.authenticated_user.clone()),
        authority_gateway_id: rt.and_then(|g| g.authority_gateway_id.clone()),
        conduit_plugin_available: rt.is_some_and(|g| g.conduit_plugin_available),
        rooms_supported: rt.is_some_and(|g| g.rooms_supported),
        rooms_setup_ready: rt.is_some_and(|g| g.rooms_setup_ready),
        identity_words: rt.map(|g| g.identity_words.clone()).unwrap_or_default(),
        profiles: rt.map(|g| g.profiles.clone()).unwrap_or_default(),
        profile_avatars: rt.map(|g| g.profile_avatars.clone()).unwrap_or_default(),
        model_providers: rt.map(|g| g.model_providers.clone()).unwrap_or_default(),
        current_model: rt.and_then(|g| g.current_model.clone()),
        current_provider: rt.and_then(|g| g.current_provider.clone()),
        seatable_profiles: rt.map(|g| g.seatable_profiles.clone()).unwrap_or_default(),
        links: rt.map(|g| g.links.clone()).unwrap_or_default(),
        direct_chat_count,
        group_count,
        waiting_count,
        last_error: rt.and_then(|g| g.last_error.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_view_defaults_to_empty_avatars_for_older_snapshots() {
        let ep = AgentEndpoint::new("gateway", "Gateway", "http://localhost");
        let view = build_gateway_view(&ep, None, &[], &[]);
        assert!(view.profile_avatars.is_empty());
        let mut stored = serde_json::to_value(view).unwrap();
        stored.as_object_mut().unwrap().remove("profile_avatars");
        let restored: GatewayView = serde_json::from_value(stored).unwrap();
        assert!(restored.profile_avatars.is_empty());
        assert!(restored.instance_id.is_none());
    }

    #[test]
    fn gateway_view_exposes_live_identity() {
        let ep = AgentEndpoint::new("gateway", "Gateway", "http://localhost");
        let rt = GatewayRuntimeState {
            instance_id: Some("inst-1".into()),
            last_known_instance_id: Some("inst-old".into()),
            ..Default::default()
        };
        let view = build_gateway_view(&ep, Some(&rt), &[], &[]);
        assert_eq!(view.instance_id.as_deref(), Some("inst-1"));
    }

    #[test]
    fn gateway_view_exposes_last_known_identity_while_offline() {
        let ep = AgentEndpoint::new("gateway", "Gateway", "http://localhost");
        let rt = GatewayRuntimeState {
            last_known_instance_id: Some("inst-2".into()),
            ..Default::default()
        };
        let view = build_gateway_view(&ep, Some(&rt), &[], &[]);
        assert_eq!(view.instance_id.as_deref(), Some("inst-2"));
    }
}
