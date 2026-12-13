//! Live WebSocket event stream handler for `HomiesEngine`.

use std::sync::Arc;

use homies_hermes::{GatewayEvent, ServerPromptRequest};
use serde_json::Value;

use crate::direct_waiting::{build_ws_item, matches_cancelled_request, server_request_matches_id};
use crate::engine::HomiesEngine;
use crate::engine_turn_reconcile::{upsert_tool_call, upsert_tool_result};
use crate::instance_identity::{accepts_stream_from, find_direct_chat_mut, same_backend};
use crate::state::{AppState, DirectChatRecord};
use crate::turn_complete::{
    admit_live_event, append_interim, apply_turn_complete, begin_turn, completion_error,
    failure_reason, is_failed_status, is_terminal_status, push_segment_break, seal_open_turn,
    unix_now, TurnOutcome,
};

/// Follow-up work an applied event asks of the engine.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EventEffects {
    /// The snapshot changed and must be emitted again.
    pub changed: bool,
    /// Open or unsubscribed sessions must resume, replay events, and check receipts.
    pub reconcile_gateway: bool,
    /// The gateway's sessions must be synced: the authority on which chats still run.
    pub sync_gateway: bool,
    /// The open direct chat's history must be refreshed.
    pub refresh_open: bool,
}

/// Whether `chat` takes live events from `gateway_id`: its own backend, through the alias it
/// listens on.
fn listens_on(st: &AppState, chat: &DirectChatRecord, gateway_id: &str) -> bool {
    same_backend(&st.gateways, &chat.gateway_id, gateway_id)
        && accepts_stream_from(&st.gateways, chat, gateway_id)
}

/// The chat a streaming event belongs to, if this gateway is the alias the chat listens on.
fn stream_chat_mut<'a>(
    st: &'a mut AppState,
    gateway_id: &str,
    sid: &str,
) -> Option<&'a mut DirectChatRecord> {
    let accepted = {
        let chat = find_direct_chat_mut(st, gateway_id, sid)?;
        let conversation_id = chat.conversation_id.clone();
        let chat = st.direct_chats.get(&conversation_id)?;
        accepts_stream_from(&st.gateways, chat, gateway_id).then_some(conversation_id)
    }?;
    st.direct_chats.get_mut(&accepted)
}

/// The chat a `run.status` belongs to: strictly the listening chat following `run_id`.
/// Never guesses an unrelated open chat, and returns `None` for a run already sealed.
fn run_chat_mut<'a>(
    st: &'a mut AppState,
    gateway_id: &str,
    run_id: &str,
) -> Option<&'a mut DirectChatRecord> {
    let named = run_id.trim();
    if named.is_empty() {
        return None;
    }
    let mut target: Option<String> = None;
    for chat in st.direct_chats.values() {
        if !listens_on(st, chat, gateway_id) {
            continue;
        }
        if chat.last_completed_run.as_deref() == Some(named) {
            return None;
        }
        if chat.run_id.as_deref() == Some(named) {
            target = Some(chat.conversation_id.clone());
        }
    }
    target.and_then(|id| st.direct_chats.get_mut(&id))
}

/// Apply one gateway event to the state and report what the engine must do next.
pub(crate) fn apply_gateway_event(
    st: &mut AppState,
    gateway_id: &str,
    event: GatewayEvent,
    now: i64,
) -> EventEffects {
    let mut fx = EventEffects::default();
    match event {
        GatewayEvent::MessageStart {
            session_id: Some(sid),
            run_id,
            ..
        } => {
            if let Some(chat) = stream_chat_mut(st, gateway_id, &sid) {
                if begin_turn(chat, run_id.as_deref(), now) {
                    fx.changed = true;
                    // A turn began, possibly from another client: fetch its prompt row.
                    fx.refresh_open = true;
                }
            }
        }
        GatewayEvent::ThinkingDelta {
            run_id,
            session_id: Some(sid),
            text,
        } => {
            if let Some(chat) = stream_chat_mut(st, gateway_id, &sid) {
                if admit_live_event(chat, run_id.as_deref()) {
                    chat.streaming_thinking.push_str(&text);
                    fx.changed = true;
                }
            }
        }
        GatewayEvent::MessageDelta {
            run_id,
            session_id: Some(sid),
            text,
            segment_break,
        } => {
            if let Some(chat) = stream_chat_mut(st, gateway_id, &sid) {
                if admit_live_event(chat, run_id.as_deref()) {
                    if segment_break {
                        push_segment_break(&mut chat.streaming_text);
                    } else {
                        chat.streaming_text.push_str(&text);
                    }
                    fx.changed = true;
                }
            }
        }
        GatewayEvent::MessageInterim {
            session_id: Some(sid),
            text,
            already_streamed,
        } => {
            if let Some(chat) = stream_chat_mut(st, gateway_id, &sid) {
                fx.changed =
                    admit_live_event(chat, None) && append_interim(chat, &text, already_streamed);
            }
        }
        GatewayEvent::ToolCall {
            run_id,
            session_id: Some(sid),
            call_id,
            name,
            arguments,
        } => {
            if let Some(chat) = stream_chat_mut(st, gateway_id, &sid) {
                if admit_live_event(chat, run_id.as_deref()) {
                    upsert_tool_call(&mut chat.tool_events, &call_id, &name, arguments);
                    fx.changed = true;
                }
            }
        }
        GatewayEvent::ToolResult {
            run_id,
            session_id: Some(sid),
            call_id,
            name,
            output,
            is_error,
        } => {
            if let Some(chat) = stream_chat_mut(st, gateway_id, &sid) {
                if admit_live_event(chat, run_id.as_deref()) {
                    upsert_tool_result(&mut chat.tool_events, &call_id, &name, output, is_error);
                    fx.changed = true;
                }
            }
        }
        GatewayEvent::MessageComplete {
            session_id: Some(sid),
            text,
            reasoning,
            status,
            error,
            receipt,
        } => {
            if let Some(chat) = stream_chat_mut(st, gateway_id, &sid) {
                if let Some(seq) = receipt.event_seq {
                    if seq > 0 && seq <= chat.last_event_seq {
                        return fx;
                    }
                    chat.last_event_seq = chat.last_event_seq.max(seq);
                }
                // Every status ends the turn; a failure also says why when it left no text.
                apply_turn_complete(
                    chat,
                    TurnOutcome {
                        text,
                        reasoning,
                        receipt: &receipt,
                        now,
                        error: completion_error(&status, error),
                    },
                );
                fx.changed = true;
                fx.refresh_open = true;
            }
        }
        GatewayEvent::RunStatus {
            run_id,
            status,
            detail,
        } if is_terminal_status(&status) => {
            if let Some(chat) = run_chat_mut(st, gateway_id, &run_id) {
                let error = is_failed_status(&status).then(|| failure_reason(detail));
                if seal_open_turn(chat, error, now) {
                    fx.changed = true;
                    fx.refresh_open = true;
                }
            }
        }
        GatewayEvent::Ready(payload) => {
            if let Some(gw) = st.gateways.get_mut(gateway_id) {
                gw.replay_epoch = payload.replay_epoch;
            }
            let listening: Vec<String> = st
                .direct_chats
                .values()
                .filter(|chat| listens_on(st, chat, gateway_id))
                .map(|chat| chat.conversation_id.clone())
                .collect();
            for cid in listening {
                if let Some(chat) = st.direct_chats.get_mut(&cid) {
                    chat.runtime_session_id = None;
                    chat.needs_resubscribe = true;
                }
            }
            fx.changed = true;
            fx.reconcile_gateway = true;
            fx.sync_gateway = true;
        }
        GatewayEvent::ReplayGap { replay_epoch, .. } => {
            if let (Some(epoch), Some(gw)) = (replay_epoch, st.gateways.get_mut(gateway_id)) {
                gw.replay_epoch = Some(epoch);
            }
            let listening: Vec<String> = st
                .direct_chats
                .values()
                .filter(|chat| listens_on(st, chat, gateway_id))
                .map(|chat| chat.conversation_id.clone())
                .collect();
            for cid in listening {
                if let Some(chat) = st.direct_chats.get_mut(&cid) {
                    chat.needs_resubscribe = true;
                }
            }
            fx.reconcile_gateway = true;
            fx.sync_gateway = true;
        }
        GatewayEvent::SessionTitle {
            session_id: Some(sid),
            title,
        } => {
            if let Some(chat) = find_direct_chat_mut(st, gateway_id, &sid) {
                chat.title = title;
                fx.changed = true;
            }
        }
        GatewayEvent::SessionsChanged => {
            fx.sync_gateway = true;
        }
        GatewayEvent::ServerRequest(req) => {
            fx.changed |= ingest_server_request(st, gateway_id, req);
        }
        GatewayEvent::RequestCancelled { request_id, .. } => {
            fx.changed |= cancel_server_request(st, gateway_id, &request_id);
        }
        GatewayEvent::RawNotification { method, params } if method == "session.info" => {
            let payload = params.get("payload").unwrap_or(&params);
            let sid = params
                .get("session_id")
                .or_else(|| payload.get("session_id"))
                .and_then(|v| v.as_str());
            if let Some(sid) = sid {
                if let Some(chat) = find_direct_chat_mut(st, gateway_id, sid) {
                    if let Some(m) = payload
                        .get("model")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        chat.model = Some(m.to_string());
                    }
                    if let Some(p) = payload
                        .get("provider")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        chat.provider = Some(p.to_string());
                    }
                    if let Some(r) = payload.get("reasoning_effort").and_then(|v| v.as_str()) {
                        chat.reasoning_effort = if r.is_empty() {
                            None
                        } else {
                            Some(r.to_string())
                        };
                    }
                    fx.changed = true;
                }
            }
        }
        _ => {}
    }
    fx
}

impl HomiesEngine {
    pub(crate) async fn handle_ws_event(self: &Arc<Self>, gateway_id: &str, event: GatewayEvent) {
        let fx = {
            let mut st = self.state.write().await;
            apply_gateway_event(&mut st, gateway_id, event, unix_now())
        };
        if fx.changed {
            self.emit_state().await;
        }
        if fx.reconcile_gateway {
            let _ = self.reconcile_gateway_sessions(gateway_id).await;
            self.emit_state().await;
        }
        if fx.sync_gateway {
            let _ = self.sync_one_gateway(gateway_id).await;
            self.emit_state().await;
        }
        if fx.refresh_open || fx.sync_gateway || fx.reconcile_gateway {
            // Off the event loop: a slow history fetch must not stall this gateway's stream.
            let engine = Arc::clone(self);
            tokio::spawn(async move {
                let _ = engine.refresh_open_direct_if_needed().await;
            });
        }
    }
}

fn ingest_server_request(st: &mut AppState, gateway_id: &str, req: ServerPromptRequest) -> bool {
    let sid = req
        .metadata
        .get("session_id")
        .or_else(|| req.metadata.get("session_ids").and_then(|v| v.get(0)))
        .and_then(Value::as_str)
        .map(str::to_string);
    let exec_gen = sid
        .as_deref()
        .and_then(|s| find_direct_chat_mut(st, gateway_id, s))
        .map(|chat| chat.execution_generation);
    let (mut item, active) = build_ws_item(gateway_id, gateway_id, &req, exec_gen);
    st.waiting_items.retain(|w| w.id != item.id);
    if let Some(gw) = st.gateways.get_mut(gateway_id) {
        gw.live_server_requests.retain(|r| r.id != req.id);
        if active {
            gw.live_server_requests.push(req);
        }
    }
    if !active {
        return true;
    }
    if let Some(cid) = item.conversation_id.take() {
        item.conversation_id = Some(st.resolve_direct_id(&cid));
    }
    st.waiting_items.push(item);
    true
}

fn cancel_server_request(st: &mut AppState, gateway_id: &str, request_id: &str) -> bool {
    let mut removed = false;
    if let Some(gw) = st.gateways.get_mut(gateway_id) {
        let before = gw.live_server_requests.len();
        gw.live_server_requests
            .retain(|r| !server_request_matches_id(r, request_id));
        removed |= gw.live_server_requests.len() != before;
    }
    let before = st.waiting_items.len();
    st.waiting_items
        .retain(|w| !matches_cancelled_request(w, gateway_id, request_id));
    removed | (st.waiting_items.len() != before)
}

#[cfg(test)]
#[path = "engine_ws_events_test.rs"]
mod tests;
