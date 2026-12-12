//! Canonical Hermes instance identity: alias resolution, canonical direct-chat keys, and
//! migration of records keyed by a gateway alias.
//!
//! Two gateway endpoints that report the same `runtime.describe` identity are aliases of one
//! backend. Their sessions map to one conversation, `dm:{instance_id}:{stored_session_id}`,
//! and one alias (the canonical one) carries that conversation's I/O.

use std::collections::BTreeMap;

#[cfg(test)]
use homies_hermes::SessionListRow;
use serde_json::Value;

use crate::engine::HomiesEngine;
use crate::error::CoreResult;
use crate::message_merge::{retag_conversation, upsert_message};
use crate::session_discovery::{durable_session_id, resolve_session_title, DiscoveredSession};
use crate::state::{AppState, DirectChatRecord, GatewayRuntimeState};
use crate::store::ConversationPref;
use crate::turn_complete::{seal_on_idle_row, unix_now};

type Gateways = BTreeMap<String, GatewayRuntimeState>;

/// A conversation id that moved; persisted prefs and drafts must follow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyMigration {
    pub from: String,
    pub to: String,
}

fn identity(gw: &GatewayRuntimeState) -> Option<&str> {
    gw.instance_id
        .as_deref()
        .or(gw.last_known_instance_id.as_deref())
}

/// True when both gateway ids are the same endpoint or aliases of one known backend.
pub(crate) fn same_backend(gateways: &Gateways, a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (gateways.get(a), gateways.get(b)) {
        (Some(ga), Some(gb)) => identity(ga).is_some() && identity(ga) == identity(gb),
        _ => false,
    }
}

/// The alias that should carry I/O for `gateway_id`'s backend: a connected session authority
/// (loopback first), else any connected alias, else the requested gateway. Without a known
/// instance identity the requested gateway is returned unchanged.
pub(crate) fn canonical_gateway_id(gateways: &Gateways, gateway_id: &str) -> String {
    let Some(me) = gateways.get(gateway_id).filter(|g| identity(g).is_some()) else {
        return gateway_id.to_string();
    };
    gateways
        .iter()
        .filter(|(_, gw)| gw.connected && identity(gw) == identity(me))
        // `max_by_key` keeps the last maximum; reverse so the smallest id wins ties.
        .rev()
        .max_by_key(|(_, gw)| (gw.session_authority, gw.loopback))
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| gateway_id.to_string())
}

/// Canonical conversation key for a stored session seen through `gateway_id`.
pub(crate) fn direct_conversation_key(
    gateways: &Gateways,
    gateway_id: &str,
    session_id: &str,
) -> String {
    let owner = gateways
        .get(gateway_id)
        .and_then(identity)
        .map(str::to_string)
        .unwrap_or_else(|| canonical_gateway_id(gateways, gateway_id));
    format!("dm:{owner}:{session_id}")
}

/// Find the chat a session-scoped event belongs to: the exact canonical key, else a record of
/// the same backend whose stored or runtime session id matches. Never crosses instances.
pub(crate) fn find_direct_chat_mut<'a>(
    st: &'a mut AppState,
    gateway_id: &str,
    sid: &str,
) -> Option<&'a mut DirectChatRecord> {
    let key = direct_conversation_key(&st.gateways, gateway_id, sid);
    if st.direct_chats.contains_key(&key) {
        return st.direct_chats.get_mut(&key);
    }
    let AppState {
        gateways,
        direct_chats,
        ..
    } = st;
    direct_chats.values_mut().find(|chat| {
        (chat.session_id == sid || chat.runtime_session_id.as_deref() == Some(sid))
            && same_backend(gateways, &chat.gateway_id, gateway_id)
    })
}

/// Stream events are taken only from the alias the chat does I/O on, so a backend reachable
/// through two connected aliases does not deliver every delta twice.
pub(crate) fn accepts_stream_from(
    gateways: &Gateways,
    chat: &DirectChatRecord,
    gateway_id: &str,
) -> bool {
    chat.gateway_id == gateway_id
        || !gateways
            .get(&chat.gateway_id)
            .is_some_and(|gw| gw.connected)
}

impl AppState {
    /// Map a conversation id the UI may still hold (keyed by an alias) to its canonical id.
    pub(crate) fn resolve_direct_id(&self, conversation_id: &str) -> String {
        let mut current = conversation_id;
        for _ in 0..8 {
            match self
                .direct_aliases
                .get(current)
                .filter(|next| next.as_str() != current)
            {
                Some(next) => current = next.as_str(),
                None => break,
            }
        }
        current.to_string()
    }

    /// Upsert direct chats for one gateway's session list under canonical keys, folding in any
    /// record, pref, or draft still keyed by an alias of the same backend.
    ///
    /// Test-only: production discovery goes through `ingest_discovered_sessions` with the
    /// cross-profile rows.
    #[cfg(test)]
    pub(crate) fn ingest_sessions(
        &mut self,
        gateway_id: &str,
        _gateway_label: &str,
        sessions: Vec<SessionListRow>,
        previews: Option<&Value>,
    ) -> Vec<KeyMigration> {
        let discovered = sessions
            .into_iter()
            .map(|row| DiscoveredSession {
                row,
                profile: None,
                runtime_session_id: None,
            })
            .collect();
        self.ingest_discovered_sessions(gateway_id, discovered, previews)
    }

    /// Upsert direct chats from cross-profile, `stored` + `live` discovered sessions.
    pub(crate) fn ingest_discovered_sessions(
        &mut self,
        gateway_id: &str,
        sessions: Vec<DiscoveredSession>,
        previews: Option<&Value>,
    ) -> Vec<KeyMigration> {
        let io_gateway = canonical_gateway_id(&self.gateways, gateway_id);
        let mut aliases: Vec<String> = self
            .gateways
            .iter()
            .filter(|(id, _)| same_backend(&self.gateways, id, gateway_id))
            .flat_map(|(id, gw)| {
                // A staged chat may be keyed by the endpoint id or by the instance identity,
                // so both spellings must be considered when promoting it.
                let mut names = vec![id.clone()];
                if let Some(inst) = identity(gw) {
                    names.push(inst.to_string());
                }
                names
            })
            .collect();
        aliases.push(gateway_id.to_string());
        aliases.sort();
        aliases.dedup();
        let mut migrations = Vec::new();
        let now = unix_now();

        for item in sessions {
            let row = item.row;
            let sid = durable_session_id(&row);
            if sid.is_empty() {
                continue;
            }
            let raw_sid = item
                .runtime_session_id
                .unwrap_or_else(|| row.effective_id().to_string());
            let key = direct_conversation_key(&self.gateways, gateway_id, &sid);
            for alias in &aliases {
                for cand in std::iter::once(sid.as_str())
                    .chain((!raw_sid.is_empty()).then_some(raw_sid.as_str()))
                    .chain(row.lineage_ids.iter().map(|s| s.trim()))
                    .filter(|s| !s.is_empty())
                {
                    migrations.extend(self.adopt_direct_chat(&format!("dm:{alias}:{cand}"), &key));
                }
            }
            let matches_sid = |chat: &DirectChatRecord| {
                chat.session_id == sid
                    || (!raw_sid.is_empty()
                        && (chat.session_id == raw_sid
                            || chat.runtime_session_id.as_deref() == Some(raw_sid.as_str())))
            };
            let extra_staged: Vec<String> = self
                .direct_chats
                .iter()
                .filter(|(cid, chat)| {
                    cid.as_str() != key
                        && same_backend(&self.gateways, &chat.gateway_id, gateway_id)
                        && matches_sid(chat)
                })
                .map(|(cid, _)| cid.clone())
                .collect();
            for staged_cid in extra_staged {
                migrations.extend(self.adopt_direct_chat(&staged_cid, &key));
            }

            let preview = previews
                .and_then(|pm| {
                    pm.get("sessions")
                        .or_else(|| pm.get("previews"))
                        .or(Some(pm))
                })
                .and_then(|m| {
                    m.get(&sid)
                        .or_else(|| (!raw_sid.is_empty()).then(|| m.get(&raw_sid)).flatten())
                })
                .and_then(|v| v.get("text").and_then(Value::as_str).or_else(|| v.as_str()))
                .map(str::to_string)
                .or_else(|| row.preview.clone().filter(|p| !p.trim().is_empty()));
            let title = resolve_session_title(&row);
            let row_ts = row.last_active.or(row.started_at).unwrap_or(0.0) as i64;
            let has_rows = row.message_count > 0 || row.live_message_count.unwrap_or(0) > 0;
            let chat = self
                .direct_chats
                .entry(key.clone())
                .or_insert_with(|| DirectChatRecord::new(&key, &io_gateway, &sid, &title));
            chat.session_id = sid;
            // An unscoped row on a multi-profile gateway must not bind its runtime id
            // to a chat whose profile is already known to be a specific one.
            let unscoped_conflict = item.profile.is_none()
                && chat.profile.is_some()
                && self
                    .gateways
                    .get(gateway_id)
                    .is_some_and(|g| g.profiles.len() > 1);
            if chat.gateway_id != io_gateway {
                // The canonical alias changed: live events must be re-subscribed through it.
                chat.gateway_id = io_gateway.clone();
                chat.runtime_session_id = None;
                chat.needs_resubscribe = true;
            } else if gateway_id == io_gateway
                && !unscoped_conflict
                && !raw_sid.is_empty()
                && raw_sid != chat.session_id
                && chat.runtime_session_id.as_deref() != Some(raw_sid.as_str())
            {
                chat.runtime_session_id = Some(raw_sid);
                // Any ingestion-driven change of the runtime binding invalidates the
                // live subscription, including overwriting a binding a concurrent
                // resume just installed and had already marked subscribed.
                chat.needs_resubscribe = true;
            }
            if !title.is_empty() {
                chat.title = title;
            }
            if item.profile.is_some() {
                chat.profile = item.profile;
            }
            if row.running {
                chat.running = true;
            } else {
                // The session is idle: end the turn, keeping whatever its stream delivered.
                seal_on_idle_row(chat, now);
            }
            chat.updated_at = chat.updated_at.max(row_ts);
            chat.has_more |= chat.messages.is_empty() && has_rows;
            if row.model.is_some() {
                chat.model = row.model;
            }
            if preview.is_some() {
                chat.last_preview = preview;
            }
            if (row.pinned == Some(true) || row.archived == Some(true))
                && !self.prefs.contains_key(&key)
            {
                let pref = ConversationPref {
                    conversation_id: key.clone(),
                    is_pinned: row.pinned == Some(true),
                    is_archived: row.archived == Some(true),
                };
                self.prefs.insert(key, pref);
            }
        }
        migrations
    }

    /// Move everything keyed by `legacy` onto `canonical`: the chat record (messages merged,
    /// never duplicated), pin/archive prefs, the draft, open intents, and the open pointer.
    pub(crate) fn adopt_direct_chat(
        &mut self,
        legacy: &str,
        canonical: &str,
    ) -> Option<KeyMigration> {
        if legacy == canonical {
            return None;
        }
        for target in self.direct_aliases.values_mut() {
            if target == legacy {
                *target = canonical.to_string();
            }
        }
        self.direct_aliases
            .insert(legacy.to_string(), canonical.to_string());
        let mut persisted = false;

        if let Some(mut old) = self.direct_chats.remove(legacy) {
            retag_conversation(&mut old.messages, legacy, canonical);
            old.conversation_id = canonical.to_string();
            match self.direct_chats.get_mut(canonical) {
                Some(kept) => merge_chat(kept, old),
                None => {
                    self.direct_chats.insert(canonical.to_string(), old);
                }
            }
        }
        if let Some(old) = self.prefs.remove(legacy) {
            let pref =
                self.prefs
                    .entry(canonical.to_string())
                    .or_insert_with(|| ConversationPref {
                        conversation_id: canonical.to_string(),
                        is_pinned: false,
                        is_archived: false,
                    });
            pref.is_pinned |= old.is_pinned;
            pref.is_archived |= old.is_archived;
            persisted = true;
        }
        if let Some(draft) = self.drafts_text.remove(legacy) {
            self.drafts_text
                .entry(canonical.to_string())
                .or_insert(draft);
            persisted = true;
        }
        for intent in self.open_intents.values_mut() {
            if intent.conversation_id == legacy {
                intent.conversation_id = canonical.to_string();
                persisted = true;
            }
        }
        if self
            .open_conversation_id
            .as_deref()
            .is_some_and(|open| open != canonical && self.resolve_direct_id(open) == canonical)
        {
            self.open_conversation_id = Some(canonical.to_string());
        }
        persisted.then(|| KeyMigration {
            from: legacy.to_string(),
            to: canonical.to_string(),
        })
    }

    /// A gateway is going away: hand its chats to another alias of the same backend, or drop
    /// them when it was the only way to reach that backend.
    pub(crate) fn release_gateway_chats(&mut self, gateway_id: &str) {
        let heir = self
            .gateways
            .keys()
            .find(|id| id.as_str() != gateway_id && same_backend(&self.gateways, id, gateway_id))
            .cloned();
        match heir {
            Some(heir) => {
                for chat in self.direct_chats.values_mut() {
                    if chat.gateway_id == gateway_id {
                        chat.gateway_id = heir.clone();
                        chat.runtime_session_id = None;
                        chat.needs_resubscribe = true;
                    }
                }
            }
            None => self.direct_chats.retain(|_, c| c.gateway_id != gateway_id),
        }
        let chats = &self.direct_chats;
        self.direct_aliases
            .retain(|_, canonical| chats.contains_key(canonical));
    }
}

fn merge_chat(kept: &mut DirectChatRecord, old: DirectChatRecord) {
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

impl HomiesEngine {
    /// The alias that carries I/O for `gateway_id`'s Hermes instance (see the module docs).
    pub async fn canonical_gateway_id(&self, gateway_id: &str) -> String {
        canonical_gateway_id(&self.state.read().await.gateways, gateway_id)
    }

    /// Persist pin/archive prefs and drafts under their migrated conversation ids.
    pub(crate) async fn persist_key_migrations(
        &self,
        migrations: &[KeyMigration],
    ) -> CoreResult<()> {
        if migrations.is_empty() {
            return Ok(());
        }
        let st = self.state.read().await;
        let store = self.store.lock().expect("store lock");
        for migration in migrations {
            if migration.from == migration.to {
                continue;
            }
            if let Some(pref) = st.prefs.get(&migration.to) {
                store.save_conversation_pref(pref)?;
            }
            store.delete_conversation_pref(&migration.from)?;
            if let Some(draft) = st.drafts_text.get(&migration.to) {
                store.save_draft(&migration.to, draft)?;
            }
            store.delete_draft(&migration.from)?;
            store.rekey_intents(&migration.from, &migration.to)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "instance_identity_test.rs"]
mod tests;
