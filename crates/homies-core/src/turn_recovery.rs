//! Merge authoritative replies and settle the matching outbound intent.

use super::*;

pub(super) fn apply_snapshot_guarded(
    chat: &mut DirectChatRecord,
    snap: &Value,
    preserve_auth: bool,
    min_gen: i64,
    min_seq: i64,
) {
    let saved = (
        chat.running,
        chat.active_admission_id.clone(),
        chat.run_id.clone(),
        chat.last_completed_run.clone(),
    );
    let _ = apply_resume_snapshot(chat, snap);
    if preserve_auth {
        (
            chat.running,
            chat.active_admission_id,
            chat.run_id,
            chat.last_completed_run,
        ) = saved;
    }
    chat.execution_generation = chat.execution_generation.max(min_gen);
    chat.last_event_seq = chat.last_event_seq.max(min_seq);
}

pub(super) fn recover_idle_turn(
    chat: &mut DirectChatRecord,
    snap: &Value,
    had_events: bool,
    had_adm: bool,
    now: i64,
) -> Option<AuthoritativeTurnState> {
    let had_streamed = has_open_buffers(chat);
    let (min_g, min_s) = (chat.execution_generation, chat.last_event_seq);
    chat.running = false;
    chat.active_admission_id = None;
    apply_snapshot_guarded(chat, snap, true, min_g, min_s);
    if turn_has_reply(chat) {
        chat.streaming_thinking.clear();
        chat.streaming_text.clear();
        chat.tool_events.clear();
        seal_open_turn(chat, None, now);
        let start = turn_start(chat);
        if let Some(txt) = chat.messages[start..]
            .iter()
            .rfind(|m| m.role == "assistant" && !m.text.is_empty())
            .map(|m| m.text.clone())
        {
            chat.last_preview = Some(txt);
        }
    } else if had_streamed {
        seal_open_turn(chat, None, now);
    } else if let Some(prev) = chat.run_id.take() {
        chat.last_completed_run = Some(prev);
    }
    chat.running = false;
    chat.active_admission_id = None;
    if turn_has_reply(chat) || had_adm || had_streamed || had_events {
        let assistant_row_id = chat.messages[turn_start(chat)..]
            .iter()
            .rfind(|m| m.role == "assistant")
            .filter(|m| m.seq > 0 && m.id == row_message_id(m.seq))
            .map(|m| m.seq);
        Some(AuthoritativeTurnState::Completed { assistant_row_id })
    } else {
        None
    }
}

fn turn_start(chat: &DirectChatRecord) -> usize {
    chat.messages
        .iter()
        .rposition(|m| m.role == "user")
        .map_or(0, |at| at + 1)
}

fn turn_has_reply(chat: &DirectChatRecord) -> bool {
    chat.messages[turn_start(chat)..]
        .iter()
        .any(|m| m.role == "assistant" || m.event_kind == TURN_ERROR_KIND)
}

pub(super) fn confirm_pending_row(chat: &mut DirectChatRecord, intent: Option<&OutboundIntent>) {
    let Some(i) = intent else { return };
    let wire = i.payload.wire_id.as_str();
    if chat.messages.iter().any(|m| {
        m.submission_id.as_deref() == Some(wire) && m.delivery_status.as_deref() == Some("pending")
    }) {
        mark_submission_sent(
            &mut chat.messages,
            wire,
            real_intent_adm(i).as_deref(),
            None,
        );
    }
}

pub(super) fn set_intent_failed(
    intent: &mut OutboundIntent,
    reason: Option<String>,
    retryable: Option<bool>,
    partial: bool,
) {
    if partial {
        intent.payload.status = OutboundIntentStatus::FailedPartial;
        intent.payload.partial_side_effects = true;
        intent.payload.failure_retryable = Some(false);
    } else {
        intent.payload.status = OutboundIntentStatus::FailedUnprocessed;
        intent.payload.failure_retryable = retryable;
    }
    intent.payload.failure_reason = reason;
}

pub(super) fn apply_terminal_to_intent(
    intent: &mut OutboundIntent,
    state: &AuthoritativeTurnState,
) {
    match state {
        AuthoritativeTurnState::Interrupted => {
            intent.payload.status = OutboundIntentStatus::Cancelled
        }
        AuthoritativeTurnState::Failed {
            reason,
            retryable,
            partial_side_effects,
        } => set_intent_failed(
            intent,
            Some(reason.clone()),
            *retryable,
            *partial_side_effects,
        ),
        _ => intent.payload.status = OutboundIntentStatus::Completed,
    }
    intent.updated_at = now_secs();
}

pub(super) fn has_open_buffers(chat: &DirectChatRecord) -> bool {
    !chat.streaming_text.is_empty()
        || !chat.streaming_thinking.is_empty()
        || !chat.tool_events.is_empty()
}

pub(super) fn current_chat_state(chat: &DirectChatRecord) -> AuthoritativeTurnState {
    if chat.active_admission_id.is_some() || chat.running {
        AuthoritativeTurnState::Running {
            admission_id: chat.active_admission_id.clone(),
        }
    } else {
        AuthoritativeTurnState::Idle
    }
}
