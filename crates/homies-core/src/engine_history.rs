//! Direct-chat history loading and live refresh of the open conversation.
//!
//! History is merged into the chat's messages (never swapped in), so optimistic sends, live
//! replies, and rows written by other clients converge on one ordered, duplicate-free list.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use homies_hermes::{GatewayConnection, GatewayHttpClient};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;

use crate::engine::HomiesEngine;
use crate::error::{CoreError, CoreResult};
use crate::history_parse::parse_history_rows;
use crate::instance_identity::canonical_gateway_id;
use crate::message_merge::merge_history;
use crate::state::DirectChatRecord;

const HISTORY_PAGE_SIZE: u32 = 50;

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

/// While a turn is streaming, its assistant and tool rows belong to the live stream.
fn holds_open_turn(chat: &DirectChatRecord) -> bool {
    chat.running
        && !(chat.streaming_text.is_empty()
            && chat.streaming_thinking.is_empty()
            && chat.tool_events.is_empty())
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
        let target = self.direct_target(conv_id).await?;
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

        let snapshot = match ws.as_ref() {
            Some(ws) => ws
                .session_resume(&target.session_id, target.profile.as_deref())
                .await
                .ok(),
            None => None,
        };
        let mut merged = false;
        {
            let mut st = self.state.write().await;
            if let Some(chat) = st.direct_chats.get_mut(&target.conversation_id) {
                chat.needs_resubscribe = false;
                if let Some(snap) = &snapshot {
                    merged = apply_resume_snapshot(chat, snap);
                }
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
        let http_res = http
            .post_history_page_for_profile(
                &target.session_id,
                HISTORY_PAGE_SIZE,
                offset,
                Some("latest"),
                target.profile.as_deref(),
            )
            .await;
        let (rows, has_more, next_cursor, reach) = match http_res {
            Ok(val) => match extract_http_history_page(val) {
                Some((rows, has_more)) => {
                    let reach = offset + rows.len() as u32;
                    (rows, has_more, None, reach)
                }
                None => match active_ws {
                    Some(ws_conn) => {
                        self.fetch_ws_transcript_page(target, ws_conn, offset)
                            .await?
                    }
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
                Some(ws_conn) => {
                    self.fetch_ws_transcript_page(target, ws_conn, offset)
                        .await?
                }
                None => return Err(CoreError::Hermes(http_err)),
            },
        };
        let parsed = parse_history_rows(&target.conversation_id, &rows);

        let mut st = self.state.write().await;
        let Some(chat) = st.direct_chats.get_mut(&target.conversation_id) else {
            return Ok(false);
        };
        let before = chat.messages.clone();
        let all_already_known = !parsed.is_empty()
            && parsed
                .iter()
                .all(|m| before.iter().any(|existing| existing.id == m.id));
        let hold = holds_open_turn(chat);
        merge_history(&mut chat.messages, parsed, hold);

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
                .session_transcript(&target.session_id, None, Some(HISTORY_PAGE_SIZE))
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
                .session_transcript(&target.session_id, Some(&cur), Some(HISTORY_PAGE_SIZE))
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
            .session_transcript(
                &target.session_id,
                saved_cursor.as_deref(),
                Some(HISTORY_PAGE_SIZE),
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

    /// Bring the open direct chat up to date with its server transcript, so prompts and
    /// replies from Conduit or another client appear without reopening the chat.
    ///
    /// Safe to call from several triggers. Refreshes never overlap: a call that arrives while
    /// one is in flight returns at once and makes the running one go around once more, since
    /// it may have read the transcript before the change that caused this call.
    pub async fn refresh_open_direct_if_needed(&self) -> CoreResult<()> {
        let gate = &self.direct_refresh;
        let Ok(_running) = gate.lock.try_lock() else {
            gate.again.store(true, Ordering::SeqCst);
            return Ok(());
        };
        loop {
            gate.again.store(false, Ordering::SeqCst);
            self.refresh_open_direct_once().await?;
            if !gate.again.swap(false, Ordering::SeqCst) {
                return Ok(());
            }
        }
    }

    async fn refresh_open_direct_once(&self) -> CoreResult<()> {
        let open = {
            let st = self.state.read().await;
            if st.locked {
                return Ok(());
            }
            st.open_conversation_id.clone()
        };
        let Some(conv_id) = open.filter(|cid| !cid.starts_with("room:")) else {
            return Ok(());
        };
        let Ok(target) = self.direct_target(&conv_id).await else {
            return Ok(());
        };
        if target.needs_resubscribe {
            self.load_direct_history(&target.conversation_id, false)
                .await?;
            self.emit_state().await;
            return Ok(());
        }
        let (http, ws, sync_lock) = {
            let conns = self.connections.lock().await;
            let Some(conn) = conns.get(&target.gateway_id) else {
                return Ok(());
            };
            (
                conn.http.clone(),
                conn.ws.clone(),
                Arc::clone(&conn.sync_lock),
            )
        };
        // Skip this round while the gateway's own sync runs; the next trigger catches up.
        let Ok(_sync) = sync_lock.try_lock() else {
            return Ok(());
        };
        if self
            .merge_history_page(&target, &http, Some(&ws), 0)
            .await?
        {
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

/// Apply a `session.resume` snapshot: runtime session id, execution generation, and the
/// transcript with its real row ids. Returns whether the snapshot carried any rows.
pub(crate) fn apply_resume_snapshot(chat: &mut DirectChatRecord, snap: &Value) -> bool {
    if let Some(live) = snap
        .get("session_id")
        .or_else(|| snap.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        chat.runtime_session_id = Some(live.to_string());
    }
    if let Some(generation) = snap.get("execution_generation").and_then(Value::as_i64) {
        chat.execution_generation = generation;
    }
    if let Some(epoch) = snap
        .get("replay_epoch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        chat.replay_epoch = Some(epoch.to_string());
    }
    if let Some(seq) = snap
        .get("last_seq")
        .or_else(|| snap.get("latest_seq"))
        .and_then(Value::as_i64)
    {
        chat.last_event_seq = chat.last_event_seq.max(seq);
    }
    let Some(rows) = snap
        .get("messages")
        .and_then(Value::as_array)
        .filter(|rows| !rows.is_empty())
    else {
        return false;
    };
    let parsed = parse_history_rows(&chat.conversation_id, rows);
    let hold = holds_open_turn(chat);
    merge_history(&mut chat.messages, parsed, hold);
    let total = snap
        .get("message_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    chat.history_offset = chat.history_offset.max(rows.len() as u32);
    chat.has_more = total > rows.len() as u64;
    chat.history_loaded = true;
    true
}

#[cfg(test)]
#[path = "engine_history_test.rs"]
mod tests;
