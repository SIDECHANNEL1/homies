//! Direct-chat history loading and live refresh of the open conversation.
//!
//! History is merged into the chat's messages (never swapped in), so optimistic sends, live
//! replies, and rows written by other clients converge on one ordered, duplicate-free list.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use homies_hermes::{GatewayConnection, GatewayHttpClient};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;

use crate::dto_views::UnifiedMessage;
use crate::engine::HomiesEngine;
use crate::error::{CoreError, CoreResult};
use crate::history_parse::parse_history_rows;
use crate::instance_identity::canonical_gateway_id;
use crate::message_merge::{is_provisional, merge_history, sort_messages, STATUS_FAILED};
use crate::state::DirectChatRecord;

const HISTORY_PAGE_SIZE: u32 = 50;
#[path = "history_snapshot.rs"]
mod snapshot;
pub(crate) use snapshot::apply_resume_snapshot;
use snapshot::merge_scoped_history;

/// Serializes refreshes of the open direct chat and coalesces requests made meanwhile.
#[derive(Default)]
pub(crate) struct DirectRefreshGate {
    lock: AsyncMutex<()>,
    again: AtomicBool,
}

/// Where a direct chat's I/O goes right now.
pub(crate) struct DirectTarget {
    pub conversation_id: String,
    pub gateway_id: String,
    pub session_id: String,
    pub runtime_session_id: Option<String>,
    pub profile: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub execution_generation: i64,
    pub needs_resubscribe: bool,
}

impl HomiesEngine {
    /// Resolve a conversation id (canonical or alias-keyed) to its chat and the canonical
    /// alias for I/O. A chat whose alias changed is re-pointed and must resume again.
    pub(crate) async fn direct_target(&self, conversation_id: &str) -> CoreResult<DirectTarget> {
        let mut st = self.state.write().await;
        let conversation_id = st.resolve_direct_id(conversation_id);
        let io_gateway = st
            .direct_chats
            .get(&conversation_id)
            .map(|chat| canonical_gateway_id(&st.gateways, &chat.gateway_id))
            .ok_or_else(|| CoreError::NotFound(format!("chat '{conversation_id}' not found")))?;
        let chat = st
            .direct_chats
            .get_mut(&conversation_id)
            .ok_or_else(|| CoreError::NotFound(format!("chat '{conversation_id}' not found")))?;
        if chat.gateway_id != io_gateway {
            chat.gateway_id = io_gateway;
            chat.runtime_session_id = None;
            chat.needs_resubscribe = true;
        }
        Ok(DirectTarget {
            conversation_id,
            gateway_id: chat.gateway_id.clone(),
            session_id: chat.session_id.clone(),
            runtime_session_id: chat.runtime_session_id.clone(),
            profile: chat.profile.clone(),
            model: chat.model.clone(),
            reasoning_effort: chat.reasoning_effort.clone(),
            execution_generation: chat.execution_generation,
            needs_resubscribe: chat.needs_resubscribe,
        })
    }

    /// Load a direct chat's history: on open, resume the session (subscribing to its events)
    /// and merge its transcript; for older messages, merge the next page back from the tail.
    pub(crate) async fn load_direct_history(
        &self,
        conv_id: &str,
        append_older: bool,
    ) -> CoreResult<()> {
        let mut target = self.direct_target(conv_id).await?;
        let http = self.clone_http(&target.gateway_id).await?;
        let ws = self
            .clone_ws(&target.gateway_id)
            .await
            .ok()
            .filter(|c| c.is_connected());
        if append_older {
            let (offset, has_more, loaded) = self
                .state
                .read()
                .await
                .direct_chats
                .get(&target.conversation_id)
                .map_or((0, false, false), |chat| {
                    (chat.history_offset, chat.has_more, chat.history_loaded)
                });
            if !has_more && (offset > 0 || loaded) {
                return Ok(());
            }
            let res = self
                .merge_history_page(&target, &http, ws.as_ref(), offset)
                .await;
            if ws.is_none() {
                res?;
            }
            return Ok(());
        }

        let prof = target.profile.as_deref();
        let snap = match &ws {
            Some(c) => c.session_resume(&target.session_id, prof).await.ok(),
            None => None,
        };
        let mut merged = false;
        {
            let mut st = self.state.write().await;
            if let Some(chat) = st.direct_chats.get_mut(&target.conversation_id) {
                if chat.session_id != target.session_id
                    || chat.profile != target.profile
                    || chat.gateway_id != target.gateway_id
                {
                    return Ok(());
                }
                chat.needs_resubscribe = snap.is_none();
                merged = snap
                    .as_ref()
                    .is_some_and(|snapshot| apply_resume_snapshot(chat, snapshot));
                target.session_id.clone_from(&chat.session_id);
                target
                    .runtime_session_id
                    .clone_from(&chat.runtime_session_id);
            }
        }
        if !merged {
            let res = self
                .merge_history_page(&target, &http, ws.as_ref(), 0)
                .await;
            if ws.is_none() {
                res?;
            }
        }
        Ok(())
    }

    /// Fetch one transcript page (HTTP `/sessions/history-page`, falling back to WS
    /// `session.transcript`) and merge it into the chat. Returns whether messages changed.
    async fn merge_history_page(
        &self,
        target: &DirectTarget,
        http: &GatewayHttpClient,
        ws: Option<&GatewayConnection>,
        offset: u32,
    ) -> CoreResult<bool> {
        let active_ws = ws.filter(|c| c.is_connected());
        let conduit_http = {
            let st = self.state.read().await;
            st.gateways
                .get(&target.gateway_id)
                .is_some_and(|gw| gw.conduit_plugin_available)
        };
        let http_res = if conduit_http {
            match http
                .post_history_page_for_profile(
                    &target.session_id,
                    HISTORY_PAGE_SIZE,
                    offset,
                    Some("latest"),
                    target.profile.as_deref(),
                )
                .await
            {
                Ok(val) => match extract_http_history_page(val) {
                    Some((rows, has_more)) => {
                        let reach = offset + rows.len() as u32;
                        Some((rows, has_more, None, reach))
                    }
                    None => match active_ws {
                        Some(ws_conn) => Some(
                            self.fetch_ws_transcript_page(target, ws_conn, offset)
                                .await?,
                        ),
                        None => {
                            return Err(CoreError::Hermes(homies_hermes::HermesError::Protocol(
                                format!(
                                    "invalid HTTP history response for '{}'",
                                    target.conversation_id
                                ),
                            )));
                        }
                    },
                },
                Err(http_err) => match active_ws {
                    Some(_) => None,
                    None => return Err(CoreError::Hermes(http_err)),
                },
            }
        } else {
            None
        };
        let (rows, has_more, next_cursor, reach) = match http_res {
            Some(res) => res,
            None => match active_ws {
                Some(ws_conn) => {
                    self.fetch_ws_transcript_page(target, ws_conn, offset)
                        .await?
                }
                None => {
                    return Err(CoreError::NotFound(format!(
                        "gateway '{}' websocket unavailable",
                        target.gateway_id
                    )));
                }
            },
        };
        let parsed = parse_history_rows(&target.conversation_id, &rows);

        let mut st = self.state.write().await;
        let Some(chat) = st.direct_chats.get_mut(&target.conversation_id) else {
            return Ok(false);
        };
        if chat.session_id != target.session_id
            || chat.profile != target.profile
            || chat.gateway_id != target.gateway_id
        {
            return Ok(false);
        }
        let before = chat.messages.clone();
        let all_already_known = !parsed.is_empty()
            && parsed
                .iter()
                .all(|m| before.iter().any(|existing| existing.id == m.id));
        merge_scoped_history(chat, parsed, false);

        let has_advancing_cursor = matches!(&next_cursor, Some(Some(_)));
        let non_advancing_duplicate = !has_advancing_cursor
            && offset > 0
            && offset as usize >= before.len()
            && all_already_known
            && before == chat.messages;
        let effective_has_more =
            if non_advancing_duplicate || (rows.is_empty() && !has_advancing_cursor) {
                false
            } else {
                has_more
            };
        let had_more = chat.has_more;
        chat.history_loaded = true;
        if offset >= chat.history_offset || reach > chat.history_offset {
            chat.history_offset = reach.max(chat.history_offset);
            chat.has_more = effective_has_more;
            if let Some(cursor) = next_cursor {
                chat.transcript_cursor = cursor;
            }
        } else if chat.transcript_cursor.is_none() {
            chat.transcript_cursor = next_cursor.flatten();
        }
        Ok(before != chat.messages || had_more != chat.has_more)
    }

    async fn fetch_ws_transcript_page(
        &self,
        target: &DirectTarget,
        ws_conn: &GatewayConnection,
        offset: u32,
    ) -> CoreResult<(Vec<Value>, bool, Option<Option<String>>, u32)> {
        let saved_cursor = if offset > 0 {
            self.state
                .read()
                .await
                .direct_chats
                .get(&target.conversation_id)
                .and_then(|chat| chat.transcript_cursor.clone())
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
        } else {
            None
        };

        if offset > 0 && saved_cursor.is_none() {
            // Seed cursor from page 1 when initial rows came from `session.resume`, then advance.
            let head = ws_conn
                .session_transcript_with_profile(
                    &target.session_id,
                    None,
                    Some(HISTORY_PAGE_SIZE),
                    target.profile.as_deref(),
                )
                .await?;
            let head_next = head
                .next_cursor
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty());
            let Some(cur) = head_next.filter(|_| head.has_more && !head.items.is_empty()) else {
                let reach = offset.max(head.items.len() as u32);
                return Ok((head.items, false, Some(None), reach));
            };
            let older = ws_conn
                .session_transcript_with_profile(
                    &target.session_id,
                    Some(&cur),
                    Some(HISTORY_PAGE_SIZE),
                    target.profile.as_deref(),
                )
                .await?;
            let clean_next = older
                .next_cursor
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty() && c.as_str() != cur.as_str());
            let has_more = older.has_more && clean_next.is_some();
            let mut combined = head.items;
            let older_len = older.items.len() as u32;
            combined.extend(older.items);
            let reach = offset + older_len;
            return Ok((combined, has_more, Some(clean_next), reach));
        }

        let page = ws_conn
            .session_transcript_with_profile(
                &target.session_id,
                saved_cursor.as_deref(),
                Some(HISTORY_PAGE_SIZE),
                target.profile.as_deref(),
            )
            .await?;
        let clean_next = page
            .next_cursor
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty() && saved_cursor.as_deref() != Some(c.as_str()));
        let has_more =
            page.has_more && clean_next.is_some() && (!page.items.is_empty() || offset > 0);
        let reach = offset + page.items.len() as u32;
        Ok((page.items, has_more, Some(clean_next), reach))
    }

    /// Bring the open direct chat up to date with its server transcript, coalescing triggers.
    pub async fn refresh_open_direct_if_needed(&self) -> CoreResult<()> {
        let gate = &self.direct_refresh;
        gate.again.store(true, Ordering::SeqCst);
        loop {
            let Ok(running) = gate.lock.try_lock() else {
                return Ok(());
            };
            gate.again.store(false, Ordering::SeqCst);
            self.refresh_open_direct_once().await?;
            drop(running);
            if !gate.again.load(Ordering::SeqCst) {
                return Ok(());
            }
        }
    }

    async fn open_direct_target(&self) -> Option<DirectTarget> {
        let st = self.state.read().await;
        let cid = st.open_conversation_id.as_deref().filter(|_| !st.locked)?;
        let cid = (!cid.starts_with("room:")).then(|| cid.to_string())?;
        drop(st);
        self.direct_target(&cid).await.ok()
    }

    async fn refresh_open_direct_once(&self) -> CoreResult<()> {
        let Some(target) = self.open_direct_target().await else {
            return Ok(());
        };
        let sync_lock = match self.connections.lock().await.get(&target.gateway_id) {
            Some(c) => Arc::clone(&c.sync_lock),
            None => return Ok(()),
        };
        let sync_guard = sync_lock.lock().await;
        self.direct_refresh.again.store(false, Ordering::SeqCst);
        let Some(cur) = self.open_direct_target().await else {
            return Ok(());
        };
        if cur.gateway_id != target.gateway_id {
            drop(sync_guard);
            self.direct_refresh.again.store(true, Ordering::SeqCst);
            return Ok(());
        }
        if cur.needs_resubscribe {
            let res = self.load_direct_history(&cur.conversation_id, false).await;
            drop(sync_guard);
            res?;
            self.emit_state().await;
            return Ok(());
        }
        let (http, ws) = match self.connections.lock().await.get(&cur.gateway_id) {
            Some(c) => (c.http.clone(), c.ws.clone()),
            None => return Ok(()),
        };
        let changed = self.merge_history_page(&cur, &http, Some(&ws), 0).await?;
        drop(sync_guard);
        if changed {
            self.emit_state().await;
        }
        Ok(())
    }
}

fn extract_http_history_page(page: Value) -> Option<(Vec<Value>, bool)> {
    if let Value::Array(rows) = page {
        let has_more = !rows.is_empty() && rows.len() as u32 >= HISTORY_PAGE_SIZE;
        return Some((rows, has_more));
    }
    let obj = page.as_object()?;
    if obj.get("ok").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let rows = obj
        .get("messages")
        .or_else(|| obj.get("items"))
        .and_then(Value::as_array)?
        .clone();
    let has_more = if rows.is_empty() {
        false
    } else {
        obj.get("has_more")
            .and_then(Value::as_bool)
            .unwrap_or(rows.len() as u32 >= HISTORY_PAGE_SIZE)
    };
    Some((rows, has_more))
}

#[cfg(test)]
#[path = "engine_history_test.rs"]
mod tests;
