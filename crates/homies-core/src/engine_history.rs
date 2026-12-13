//! Direct-chat history loading and live refresh of the open conversation.
//! History is merged into chat messages so optimistic sends, live replies, and transcript rows converge.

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
    /// Resolve a conversation id (canonical or alias-keyed) to its chat and canonical I/O alias.
    pub(crate) async fn direct_target(&self, conversation_id: &str) -> CoreResult<DirectTarget> {
        let mut st = self.state.write().await;
        let cid = st.resolve_direct_id(conversation_id);
        let err = || CoreError::NotFound(format!("chat '{cid}' not found"));
        let io_gw = st
            .direct_chats
            .get(&cid)
            .map(|c| canonical_gateway_id(&st.gateways, &c.gateway_id))
            .ok_or_else(err)?;
        let chat = st.direct_chats.get_mut(&cid).ok_or_else(err)?;
        if chat.gateway_id != io_gw {
            chat.gateway_id = io_gw;
            chat.runtime_session_id = None;
            chat.needs_resubscribe = true;
        }
        Ok(DirectTarget {
            conversation_id: cid,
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

    /// Load a direct chat's history: on open, resume and merge; else page older rows.
    pub(crate) async fn load_direct_history(
        &self,
        conv_id: &str,
        append_older: bool,
    ) -> CoreResult<()> {
        let mut target = self.direct_target(conv_id).await?;
        let http = self.clone_http(&target.gateway_id).await?;
        let ws = self.clone_ws(&target.gateway_id).await.ok();
        if append_older {
            let st = self.state.read().await;
            let off = st
                .direct_chats
                .get(&target.conversation_id)
                .map_or(0, |c| c.history_offset);
            drop(st);
            let _ = self
                .merge_history_page(&target, &http, ws.as_ref(), off)
                .await;
            return Ok(());
        }
        let prof = target.profile.as_deref();
        let snap = match &ws {
            Some(c) => c.session_resume(&target.session_id, prof).await.ok(),
            None => None,
        };
        let mut merged = false;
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
                .is_some_and(|s| apply_resume_snapshot(chat, s));
            target.session_id.clone_from(&chat.session_id);
            target
                .runtime_session_id
                .clone_from(&chat.runtime_session_id);
        }
        drop(st);
        if !merged {
            let _ = self
                .merge_history_page(&target, &http, ws.as_ref(), 0)
                .await;
        }
        Ok(())
    }

    /// Fetch one transcript page (Conduit HTTP when available, else WS `session.transcript`).
    async fn merge_history_page(
        &self,
        target: &DirectTarget,
        http: &GatewayHttpClient,
        ws: Option<&GatewayConnection>,
        offset: u32,
    ) -> CoreResult<bool> {
        let sid = &target.session_id;
        let (conduit_http, saved_cursor) = {
            let st = self.state.read().await;
            let ok = st
                .gateways
                .get(&target.gateway_id)
                .is_some_and(|gw| gw.conduit_plugin_available);
            let cur = (offset > 0)
                .then(|| st.direct_chats.get(&target.conversation_id))
                .flatten()
                .and_then(|c| c.transcript_cursor.clone());
            (ok, cur)
        };
        let http_res = if conduit_http {
            match http
                .post_history_page(sid, HISTORY_PAGE_SIZE, offset, Some("latest"))
                .await
            {
                Ok(p) => {
                    let arr = p.get("messages").or_else(|| p.get("items"));
                    let r = arr.and_then(Value::as_array).cloned().unwrap_or_default();
                    let more = p
                        .get("has_more")
                        .and_then(Value::as_bool)
                        .unwrap_or(r.len() as u32 >= HISTORY_PAGE_SIZE);
                    Some((r, more, None))
                }
                Err(http_err) if ws.is_none() => return Err(CoreError::Hermes(http_err)),
                Err(_) => None,
            }
        } else {
            None
        };
        let (rows, has_more, next_cursor) = match http_res {
            Some(res) => res,
            None => {
                let err_msg = format!("gateway '{}' websocket unavailable", target.gateway_id);
                let ws_conn = ws.ok_or(CoreError::NotFound(err_msg))?;
                let cur = saved_cursor.as_deref();
                let prof = target.profile.as_deref();
                let page = ws_conn
                    .session_transcript_with_profile(sid, cur, Some(HISTORY_PAGE_SIZE), prof)
                    .await?;
                (page.items, page.has_more, Some(page.next_cursor))
            }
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
        let (before, had_more) = (chat.messages.clone(), chat.has_more);
        merge_scoped_history(chat, parsed, false);
        if let Some(cur) = next_cursor {
            chat.transcript_cursor = cur;
        }
        let reach = offset + rows.len() as u32;
        if reach > chat.history_offset || chat.history_offset == 0 {
            chat.history_offset = reach;
            chat.has_more = has_more;
        }
        Ok(before != chat.messages || had_more != chat.has_more)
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

#[cfg(test)]
#[path = "engine_history_test.rs"]
mod tests;
