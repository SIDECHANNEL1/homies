//! Preserve concurrent sends while applying the outcome of an earlier submission.
use super::*;

pub(super) fn receipt_matches_intent(r: &PromptReceipt, i: &OutboundIntent) -> bool {
    (r.admission_id.is_some() && i.payload.admission_id == r.admission_id)
        || r.submission_id.as_deref() == Some(i.payload.wire_id.as_str())
}

pub(super) fn detach_other_pending_users(
    messages: &mut Vec<UnifiedMessage>,
    target_wire: Option<&str>,
    other_open_wires: &[String],
    snap_msgs: &[UnifiedMessage],
) -> Vec<UnifiedMessage> {
    let mut kept = Vec::with_capacity(messages.len());
    let mut detached = Vec::new();
    let mut seen_user = false;
    for m in std::mem::take(messages) {
        let is_pending_user = m.role == "user"
            && m.is_outgoing
            && is_provisional(&m)
            && m.delivery_status.as_deref() == Some(STATUS_PENDING);
        let sub = m.submission_id.as_deref();
        let in_snap = sub.is_some_and(|s| {
            snap_msgs.iter().any(|sm| {
                sm.role == "user"
                    && (sm.submission_id.as_deref() == Some(s)
                        || sm.client_id.as_deref() == Some(s))
            })
        });
        let snap_other = snap_msgs.iter().any(|sm| {
            sm.role == "user" && sm.submission_id.is_some() && sm.submission_id.as_deref() != sub
        });
        let hold = is_pending_user
            && (sub.is_some_and(|s| other_open_wires.iter().any(|w| w == s))
                || target_wire.is_some_and(|tw| sub != Some(tw))
                || (target_wire.is_none() && !in_snap && (seen_user || snap_other)));
        if m.role == "user" && !hold {
            seen_user = true;
        }
        if hold {
            detached.push(m);
        } else {
            kept.push(m);
        }
    }
    *messages = kept;
    detached
}

pub(super) fn restore_pending_users(chat: &mut DirectChatRecord, pending: Vec<UnifiedMessage>) {
    for row in pending {
        let confirmed = row.submission_id.as_deref().is_some_and(|s| {
            chat.messages.iter().any(|m| {
                m.role == "user"
                    && !is_provisional(m)
                    && (m.submission_id.as_deref() == Some(s) || m.client_id.as_deref() == Some(s))
            })
        });
        if !confirmed {
            upsert_message(&mut chat.messages, row);
        }
    }
}

pub(super) fn next_remaining_intent_adm(
    st: &AppState,
    resolved_id: &str,
    active_intent: Option<&OutboundIntent>,
    settled_active: bool,
    valid_receipt: Option<&PromptReceipt>,
) -> Option<Option<String>> {
    st.open_intents
        .values()
        .filter(|o| {
            is_active_send_intent(o)
                && st.resolve_direct_id(&o.conversation_id) == resolved_id
                && active_intent
                    .as_ref()
                    .is_none_or(|i| !settled_active || o.intent_id != i.intent_id)
                && valid_receipt
                    .as_ref()
                    .is_none_or(|r| !(r.is_terminal() && receipt_matches_intent(r, o)))
        })
        .max_by_key(|o| {
            (
                o.payload.status == OutboundIntentStatus::Admitted,
                real_intent_adm(o).is_some(),
                o.updated_at,
            )
        })
        .map(real_intent_adm)
}

pub(super) fn current_open_state(
    chat: &DirectChatRecord,
    intent: Option<&OutboundIntent>,
) -> AuthoritativeTurnState {
    if chat.active_admission_id.is_some() || chat.running || intent.is_some() {
        AuthoritativeTurnState::Running {
            admission_id: chat.active_admission_id.clone(),
        }
    } else {
        AuthoritativeTurnState::Idle
    }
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
