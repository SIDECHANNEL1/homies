//! Gateway hidden-session discovery visibility rules for cached 1:1 direct chats.
//!
//! Real Hermes dashboard `session.list` responses need not include `hidden` or `archived` fields.
//! Sessions discovered exclusively via widened (`include_hidden = true`) queries remain
//! `SessionVisibility::WidenedOnly` until observed in a normal (`include_hidden = false`) query,
//! keeping gateway visibility distinct from local archive preferences.

use std::collections::HashSet;
use std::sync::Arc;

use homies_hermes::SessionListRow;
#[cfg(test)]
use serde_json::Value;

use crate::engine::HomiesEngine;
use crate::error::CoreResult;
#[cfg(test)]
use crate::instance_identity::KeyMigration;
use crate::instance_identity::{direct_conversation_key, same_backend};
use crate::message_merge::upsert_message;
use crate::session_discovery::{durable_session_id, DiscoveredSession};
use crate::state::{AppState, DirectChatRecord};

/// Discovery visibility origin of a cached 1:1 `DirectChatRecord`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SessionVisibility {
    /// Created locally or observed in at least one normal (`include_hidden = false`) query.
    #[default]
    Normal,
    /// Observed exclusively in widened (`include_hidden = true`) queries so far.
    WidenedOnly,
}

impl SessionVisibility {
    pub(crate) fn from_query(include_hidden: bool) -> Self {
        if include_hidden {
            Self::WidenedOnly
        } else {
            Self::Normal
        }
    }

    pub(crate) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Normal, _) | (_, Self::Normal) => Self::Normal,
            (Self::WidenedOnly, Self::WidenedOnly) => Self::WidenedOnly,
        }
    }

    pub(crate) fn is_visible(self, include_hidden_sessions: bool) -> bool {
        include_hidden_sessions || self == Self::Normal
    }
}

/// True unless both profiles are explicitly present and name different profiles.
pub(crate) fn profiles_compatible(left: Option<&str>, right: Option<&str>) -> bool {
    fn normalized(profile: Option<&str>) -> Option<&str> {
        profile.map(str::trim).filter(|s| !s.is_empty())
    }
    match (normalized(left), normalized(right)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// True when `chat` belongs to `sid` (or non-empty `raw_sid`) under a compatible profile.
pub(crate) fn chat_matches_discovered_sid(
    chat: &DirectChatRecord,
    sid: &str,
    raw_sid: &str,
    row_profile: Option<&str>,
) -> bool {
    if !profiles_compatible(chat.profile.as_deref(), row_profile) {
        return false;
    }
    chat.session_id == sid
        || (!raw_sid.is_empty()
            && (chat.session_id == raw_sid || chat.runtime_session_id.as_deref() == Some(raw_sid)))
}

pub(crate) fn merge_direct_chat_records(kept: &mut DirectChatRecord, old: DirectChatRecord) {
    kept.visibility = kept.visibility.merge(old.visibility);
    for msg in old.messages {
        upsert_message(&mut kept.messages, msg);
    }
    if kept.runtime_session_id.is_none() && kept.gateway_id == old.gateway_id {
        kept.runtime_session_id = old.runtime_session_id;
    }
    if kept.title.trim().is_empty() && !old.title.trim().is_empty() {
        kept.title = old.title;
    }
    kept.profile = kept.profile.take().or(old.profile);
    kept.model = kept.model.take().or(old.model);
    kept.provider = kept.provider.take().or(old.provider);
    kept.reasoning_effort = kept.reasoning_effort.take().or(old.reasoning_effort);
    kept.last_preview = kept.last_preview.take().or(old.last_preview);
    kept.running |= old.running;
    kept.has_more |= old.has_more;
    kept.updated_at = kept.updated_at.max(old.updated_at);
    kept.execution_generation = kept.execution_generation.max(old.execution_generation);
    kept.history_offset = kept.history_offset.max(old.history_offset);
    kept.active_admission_id = kept.active_admission_id.take().or(old.active_admission_id);
    kept.last_event_seq = kept.last_event_seq.max(old.last_event_seq);
    kept.replay_epoch = kept.replay_epoch.take().or(old.replay_epoch);
    kept.transcript_cursor = kept.transcript_cursor.take().or(old.transcript_cursor);
    if kept.streaming_text.is_empty() && kept.streaming_thinking.is_empty() {
        kept.streaming_text = old.streaming_text;
        kept.streaming_thinking = old.streaming_thinking;
    }
    if kept.tool_events.is_empty() {
        kept.tool_events = old.tool_events;
    }
}

/// Collect `(idle_durable_sids, effective_preview_sids)` from a discovery batch.
pub(crate) fn partition_discovered_ids(
    discovered: &[DiscoveredSession],
) -> (HashSet<String>, Vec<String>) {
    let idle_sids = discovered
        .iter()
        .filter(|d| !d.row.running)
        .map(|d| durable_session_id(&d.row))
        .filter(|id| !id.is_empty())
        .collect();
    let session_ids = discovered
        .iter()
        .map(|d| d.row.effective_id().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    (idle_sids, session_ids)
}

impl AppState {
    pub(crate) fn is_direct_chat_visible(&self, chat: &DirectChatRecord) -> bool {
        chat.visibility.is_visible(self.include_hidden_sessions)
    }

    pub(crate) fn can_adopt_for_profile(&self, cid: &str, row_profile: Option<&str>) -> bool {
        self.direct_chats
            .get(cid)
            .is_none_or(|chat| profiles_compatible(chat.profile.as_deref(), row_profile))
    }

    pub(crate) fn is_session_row_visible(&self, gateway_id: &str, row: &SessionListRow) -> bool {
        if self.include_hidden_sessions {
            return true;
        }
        let sid = durable_session_id(row);
        if sid.is_empty() {
            return false;
        }
        let key = direct_conversation_key(&self.gateways, gateway_id, &sid);
        let resolved = self.resolve_direct_id(&key);
        self.direct_chats
            .get(&resolved)
            .is_none_or(|chat| self.is_direct_chat_visible(chat))
    }

    pub(crate) fn set_hidden_sessions_enabled(&mut self, include_hidden: bool) -> bool {
        let changed = self.include_hidden_sessions != include_hidden;
        self.include_hidden_sessions = include_hidden;
        if !include_hidden {
            let gw_ids: Vec<String> = self.gateways.keys().cloned().collect();
            for gw_id in gw_ids {
                let keep: Vec<bool> = self.gateways[&gw_id]
                    .sessions
                    .iter()
                    .map(|row| self.is_session_row_visible(&gw_id, row))
                    .collect();
                if let Some(gw) = self.gateways.get_mut(&gw_id) {
                    let mut iter = keep.into_iter();
                    gw.sessions.retain(|_| iter.next().unwrap_or(true));
                }
            }
        }
        changed
    }

    #[cfg(test)]
    pub(crate) fn apply_gateway_discovery(
        &mut self,
        gateway_id: &str,
        discovered: Vec<DiscoveredSession>,
        previews: Option<&Value>,
        queried_include_hidden: bool,
    ) -> Vec<KeyMigration> {
        let rows: Vec<SessionListRow> = discovered.iter().map(|d| d.row.clone()).collect();
        let migrations = self.ingest_discovered_sessions_with_mode(
            gateway_id,
            discovered,
            previews,
            queried_include_hidden,
        );
        let visible_rows: Vec<SessionListRow> = rows
            .into_iter()
            .filter(|row| self.is_session_row_visible(gateway_id, row))
            .collect();
        if let Some(gw) = self.gateways.get_mut(gateway_id) {
            if !queried_include_hidden || self.include_hidden_sessions || gw.sessions.is_empty() {
                gw.sessions = visible_rows;
            }
        }
        migrations
    }

    pub(crate) fn idle_admission_conversations(
        &self,
        gateway_id: &str,
        idle_sids: &HashSet<String>,
    ) -> Vec<String> {
        self.direct_chats
            .values()
            .filter(|chat| {
                same_backend(&self.gateways, &chat.gateway_id, gateway_id)
                    && chat.active_admission_id.is_some()
                    && idle_sids.contains(&chat.session_id)
            })
            .map(|chat| chat.conversation_id.clone())
            .collect()
    }
}

impl HomiesEngine {
    pub(crate) async fn handle_set_include_hidden_sessions(
        self: &Arc<Self>,
        include_hidden: bool,
    ) -> CoreResult<()> {
        let changed = self
            .state
            .write()
            .await
            .set_hidden_sessions_enabled(include_hidden);
        if changed && !include_hidden {
            self.emit_state().await;
        }
        self.refresh_all_gateways().await
    }
}
