//! Apply authoritative admission receipts without replaying the prompt.
use super::AuthoritativeTurnState;
use crate::history_parse::row_message_id;
use crate::message_merge::mark_submission_sent;
use crate::state::DirectChatRecord;
use crate::turn_complete::{apply_turn_complete, failure_reason, TurnOutcome};
use homies_hermes::{PromptOutcome, PromptReceipt, TurnReceipt};

pub(super) fn apply_prompt_receipt(
    chat: &mut DirectChatRecord,
    r: &PromptReceipt,
    had_terminal_event: bool,
    now: i64,
    changed: &mut bool,
    needs_history_refresh: &mut bool,
) -> AuthoritativeTurnState {
    if let Some(gen_val) = r.execution_generation {
        if gen_val > chat.execution_generation {
            chat.execution_generation = gen_val;
            *changed = true;
        }
    }
    if let (Some(row), Some(sub)) = (r.user_row_id, r.submission_id.as_deref()) {
        mark_submission_sent(
            &mut chat.messages,
            sub,
            r.admission_id.as_deref(),
            Some((row_message_id(row), row)),
        );
        *changed = true;
    }

    match &r.outcome {
        PromptOutcome::Queued => {
            let adm = r
                .admission_id
                .clone()
                .or_else(|| chat.active_admission_id.clone())
                .unwrap_or_default();
            if !adm.is_empty() && chat.active_admission_id.as_deref() != Some(adm.as_str()) {
                chat.active_admission_id = Some(adm.clone());
                *changed = true;
            }
            AuthoritativeTurnState::Queued { admission_id: adm }
        }
        PromptOutcome::Running => {
            let adm = r
                .admission_id
                .clone()
                .or_else(|| chat.active_admission_id.clone());
            if adm.is_some() && chat.active_admission_id != adm {
                chat.active_admission_id = adm.clone();
                *changed = true;
            }
            if !chat.running {
                chat.running = true;
                *changed = true;
            }
            AuthoritativeTurnState::Running { admission_id: adm }
        }
        PromptOutcome::Completed | PromptOutcome::Interrupted => {
            seal_terminal_receipt(chat, r, None, now, changed, needs_history_refresh);
            if matches!(r.outcome, PromptOutcome::Interrupted) {
                AuthoritativeTurnState::Interrupted
            } else {
                AuthoritativeTurnState::Completed {
                    assistant_row_id: r.assistant_row_id,
                }
            }
        }
        PromptOutcome::Failed => {
            let partial = r.partial_side_effects
                || !chat.tool_events.is_empty()
                || r.admission_id.as_deref().is_some_and(|adm| {
                    chat.messages.iter().any(|m| {
                        m.admission_id.as_deref() == Some(adm) && !m.tool_events.is_empty()
                    })
                });
            let reason = failure_reason(r.failure_reason.clone());
            if !had_terminal_event || chat_has_open_stream(chat) {
                seal_terminal_receipt(
                    chat,
                    r,
                    Some(reason.clone()),
                    now,
                    changed,
                    needs_history_refresh,
                );
            } else if chat.active_admission_id.take().is_some() {
                *changed = true;
            }
            *needs_history_refresh = true;
            AuthoritativeTurnState::Failed {
                reason,
                retryable: r.failure_retryable,
                partial_side_effects: partial,
            }
        }
        PromptOutcome::Other(_) => {
            if chat.running || chat.active_admission_id.is_some() {
                AuthoritativeTurnState::Running {
                    admission_id: chat.active_admission_id.clone(),
                }
            } else {
                AuthoritativeTurnState::Idle
            }
        }
    }
}

fn seal_terminal_receipt(
    chat: &mut DirectChatRecord,
    r: &PromptReceipt,
    error: Option<String>,
    now: i64,
    changed: &mut bool,
    needs_history_refresh: &mut bool,
) {
    let turn_receipt = TurnReceipt {
        admission_id: r.admission_id.clone(),
        submission_id: r.submission_id.clone(),
        user_row_id: r.user_row_id,
        assistant_row_id: r.assistant_row_id,
        ..Default::default()
    };
    if chat_has_open_stream(chat) || error.is_some() {
        apply_turn_complete(
            chat,
            TurnOutcome {
                text: String::new(),
                reasoning: None,
                receipt: &turn_receipt,
                now,
                error,
            },
        );
        *changed = true;
    } else if chat.active_admission_id.take().is_some() {
        *changed = true;
    }
    *needs_history_refresh = true;
}

fn chat_has_open_stream(chat: &DirectChatRecord) -> bool {
    chat.running
        || !chat.streaming_text.is_empty()
        || !chat.streaming_thinking.is_empty()
        || !chat.tool_events.is_empty()
}
