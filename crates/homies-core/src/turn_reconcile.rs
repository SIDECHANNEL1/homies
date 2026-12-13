//! Authoritative direct-chat turn state reconciliation across WS replay and `prompt.receipt`.

use homies_hermes::{notification_to_event, GatewayEvent, PromptReceipt, RpcNotification};
use serde_json::Value;

use crate::engine_turn_reconcile::{upsert_tool_call, upsert_tool_result};
#[path = "turn_reconcile_receipt.rs"]
mod receipt;
use crate::state::DirectChatRecord;
use crate::turn_complete::{
    admit_live_event, append_interim, apply_turn_complete, begin_turn, completion_error,
    failure_reason, is_failed_status, is_interrupted_status, is_terminal_status,
    push_segment_break, seal_open_turn, TurnOutcome,
};
use receipt::apply_prompt_receipt;

/// Authoritative turn state produced by reconciling replayed events and `prompt.receipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthoritativeTurnState {
    /// No turn is open on this chat.
    Idle,
    /// Turn is queued behind an active turn on the gateway.
    Queued {
        /// Gateway admission id for the queued prompt.
        admission_id: String,
    },
    /// Turn is actively running or awaiting interactive input.
    Running {
        /// Gateway admission id when known.
        admission_id: Option<String>,
    },
    /// Turn completed normally.
    Completed {
        /// Durable assistant transcript row id when known.
        assistant_row_id: Option<i64>,
    },
    /// Turn was interrupted or cancelled before completing.
    Interrupted,
    /// Turn terminated with a failure.
    Failed {
        /// Human-readable reason reported by the gateway.
        reason: String,
        /// Whether the gateway considers the failure safe to retry.
        retryable: Option<bool>,
        /// Whether tools or other side effects ran prior to failure.
        partial_side_effects: bool,
    },
}

impl AuthoritativeTurnState {
    /// True while the turn is non-terminal (`Queued` or `Running`).
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Queued { .. } | Self::Running { .. })
    }

    /// True once the turn reached a terminal state (`Completed`, `Interrupted`, or `Failed`).
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Interrupted | Self::Failed { .. }
        )
    }
}

/// Outcome of reconciling a [`DirectChatRecord`] against replay events and an optional receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReconcileResult {
    /// Authoritative turn state after reconciliation.
    pub state: AuthoritativeTurnState,
    /// True when the chat state mutated.
    pub changed: bool,
    /// True when the open chat should refresh its durable transcript slice.
    pub needs_history_refresh: bool,
}

/// Parse a `session.events.since` RPC response payload into sequenced [`GatewayEvent`] pairs.
pub fn parse_replay_events(value: &Value) -> Vec<(Option<i64>, GatewayEvent)> {
    let items = value
        .get("events")
        .or_else(|| value.get("items"))
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    let Some(items) = items else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let seq = item
            .get("seq")
            .or_else(|| item.get("sequence"))
            .or_else(|| item.get("params").and_then(|p| p.get("seq")))
            .and_then(Value::as_i64);
        let notif = if let Some(method) = item.get("method").and_then(Value::as_str) {
            RpcNotification::new(method, item.get("params").cloned())
        } else if item.get("type").and_then(Value::as_str).is_some() {
            RpcNotification::new("event", Some(item.clone()))
        } else {
            continue;
        };
        if let Ok(event) = notification_to_event(notif) {
            out.push((seq, event));
        }
    }
    out
}

/// Reconcile a [`DirectChatRecord`] against replayed stream events and an optional `prompt.receipt`.
///
/// Never clears `chat.running` while an `admission_id` remains non-terminal.
pub fn reconcile_direct_turn(
    chat: &mut DirectChatRecord,
    replayed_events: &[(Option<i64>, GatewayEvent)],
    receipt: Option<&PromptReceipt>,
    now: i64,
) -> TurnReconcileResult {
    let mut changed = false;
    let mut needs_history_refresh = false;
    let mut terminal_from_events: Option<AuthoritativeTurnState> = None;

    for (seq, event) in replayed_events {
        if let Some(s) = *seq {
            if chat.last_event_seq > 0 && s <= chat.last_event_seq {
                continue;
            }
            chat.last_event_seq = chat.last_event_seq.max(s);
        }
        apply_replayed_event(
            chat,
            event,
            now,
            &mut changed,
            &mut needs_history_refresh,
            &mut terminal_from_events,
        );
    }

    let state = match receipt {
        Some(r) => apply_prompt_receipt(
            chat,
            r,
            terminal_from_events.is_some(),
            now,
            &mut changed,
            &mut needs_history_refresh,
        ),
        None => match terminal_from_events {
            Some(terminal) => terminal,
            None if chat.active_admission_id.is_some() => AuthoritativeTurnState::Running {
                admission_id: chat.active_admission_id.clone(),
            },
            None if chat.running => AuthoritativeTurnState::Running { admission_id: None },
            None => AuthoritativeTurnState::Idle,
        },
    };

    TurnReconcileResult {
        state,
        changed,
        needs_history_refresh,
    }
}

fn apply_replayed_event(
    chat: &mut DirectChatRecord,
    event: &GatewayEvent,
    now: i64,
    changed: &mut bool,
    needs_history_refresh: &mut bool,
    terminal_from_events: &mut Option<AuthoritativeTurnState>,
) {
    match event {
        GatewayEvent::MessageStart { run_id, .. } => {
            *changed |= begin_turn(chat, run_id.as_deref(), now);
        }
        GatewayEvent::ThinkingDelta { run_id, text, .. } => {
            if admit_live_event(chat, run_id.as_deref()) {
                chat.streaming_thinking.push_str(text);
                *changed = true;
            }
        }
        GatewayEvent::MessageDelta {
            run_id,
            text,
            segment_break,
            ..
        } => {
            if admit_live_event(chat, run_id.as_deref()) {
                if *segment_break {
                    push_segment_break(&mut chat.streaming_text);
                } else {
                    chat.streaming_text.push_str(text);
                }
                *changed = true;
            }
        }
        GatewayEvent::MessageInterim {
            text,
            already_streamed,
            ..
        } => {
            *changed |=
                admit_live_event(chat, None) && append_interim(chat, text, *already_streamed);
        }
        GatewayEvent::ToolCall {
            run_id,
            call_id,
            name,
            arguments,
            ..
        } => {
            if admit_live_event(chat, run_id.as_deref()) {
                upsert_tool_call(&mut chat.tool_events, call_id, name, arguments.clone());
                *changed = true;
            }
        }
        GatewayEvent::ToolResult {
            run_id,
            call_id,
            name,
            output,
            is_error,
            ..
        } => {
            if admit_live_event(chat, run_id.as_deref()) {
                upsert_tool_result(
                    &mut chat.tool_events,
                    call_id,
                    name,
                    output.clone(),
                    *is_error,
                );
                *changed = true;
            }
        }
        GatewayEvent::SessionTitle { title, .. } if !title.is_empty() && chat.title != *title => {
            chat.title = title.clone();
            *changed = true;
        }
        GatewayEvent::MessageComplete {
            text,
            reasoning,
            status,
            error,
            receipt: r,
            ..
        } => {
            let (state, reason) = terminal_state_from_status(
                status,
                completion_error(status, error.clone()),
                r.assistant_row_id,
                !chat.tool_events.is_empty(),
            );
            apply_turn_complete(
                chat,
                TurnOutcome {
                    text: text.clone(),
                    reasoning: reasoning.clone(),
                    receipt: r,
                    now,
                    error: reason,
                },
            );
            *terminal_from_events = Some(state);
            *changed = true;
            *needs_history_refresh = true;
        }
        GatewayEvent::RunStatus {
            run_id,
            status,
            detail,
        } if is_terminal_status(status)
            && !run_id.is_empty()
            && chat.run_id.as_deref() == Some(run_id.as_str()) =>
        {
            let (state, reason) = terminal_state_from_status(
                status,
                is_failed_status(status).then(|| failure_reason(detail.clone())),
                None,
                !chat.tool_events.is_empty(),
            );
            if seal_open_turn(chat, reason, now) {
                *changed = true;
                *needs_history_refresh = true;
            }
            *terminal_from_events = Some(state);
        }
        _ => {}
    }
}

fn terminal_state_from_status(
    status: &str,
    failure: Option<String>,
    assistant_row_id: Option<i64>,
    partial_side_effects: bool,
) -> (AuthoritativeTurnState, Option<String>) {
    if let Some(reason) = failure {
        return (
            AuthoritativeTurnState::Failed {
                reason: reason.clone(),
                retryable: None,
                partial_side_effects,
            },
            Some(reason),
        );
    }
    if is_interrupted_status(status) {
        return (AuthoritativeTurnState::Interrupted, None);
    }
    (AuthoritativeTurnState::Completed { assistant_row_id }, None)
}

#[cfg(test)]
#[path = "turn_reconcile_test.rs"]
mod tests;
