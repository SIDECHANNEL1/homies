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

pub(super) struct IdleTurnScope<'a> {
    pub(super) had_events: bool,
    pub(super) had_adm: bool,
    pub(super) intent: Option<&'a OutboundIntent>,
    pub(super) real_adm: Option<&'a str>,
    pub(super) replied_ids: &'a [String],
}

pub(super) fn recover_idle_turn(
    chat: &mut DirectChatRecord,
    snap: &Value,
    scope: &IdleTurnScope<'_>,
    now: i64,
) -> Option<AuthoritativeTurnState> {
    let had_streamed = has_open_buffers(chat);
    let had_tools = !chat.tool_events.is_empty();
    let (min_g, min_s) = (chat.execution_generation, chat.last_event_seq);
    chat.running = false;
    chat.active_admission_id = None;
    apply_snapshot_guarded(chat, snap, true, min_g, min_s);
    let start = turn_start_for(chat, scope.intent, scope.real_adm, scope.replied_ids);
    if turn_has_outcome(chat, start) {
        chat.streaming_thinking.clear();
        chat.streaming_text.clear();
        chat.tool_events.clear();
        seal_open_turn(chat, None, now);
        let start = turn_start_for(chat, scope.intent, scope.real_adm, scope.replied_ids);
        if let Some(txt) = chat.messages[start..]
            .iter()
            .rfind(|m| m.role == "assistant" && !m.text.is_empty())
            .or_else(|| {
                chat.messages[start..]
                    .iter()
                    .rfind(|m| is_turn_error_row(m) && !m.text.is_empty())
            })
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
    let start = turn_start_for(chat, scope.intent, scope.real_adm, scope.replied_ids);
    if let Some(failed) = turn_error_without_assistant(&chat.messages[start..], had_tools) {
        return Some(failed);
    }
    if turn_has_outcome(chat, start) || scope.had_adm || had_streamed || scope.had_events {
        let assistant_row_id = chat.messages[start..]
            .iter()
            .rfind(|m| m.role == "assistant")
            .filter(|m| m.seq > 0 && m.id == row_message_id(m.seq))
            .map(|m| m.seq);
        Some(AuthoritativeTurnState::Completed { assistant_row_id })
    } else {
        None
    }
}

pub(super) fn is_turn_error_row(m: &UnifiedMessage) -> bool {
    m.event_kind == TURN_ERROR_KIND
        || m.failure.is_some()
        || (m.event_kind == "service" && m.id.contains("turn-error:"))
}

fn turn_error_without_assistant(
    turn_msgs: &[UnifiedMessage],
    had_tools: bool,
) -> Option<AuthoritativeTurnState> {
    if turn_msgs.iter().any(|m| m.role == "assistant") {
        return None;
    }
    let err_row = turn_msgs.iter().rfind(|m| is_turn_error_row(m))?;
    let raw_reason = err_row
        .failure
        .as_ref()
        .and_then(|f| f.failure_reason.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let t = err_row.text.trim();
            let t = t.strip_prefix("Turn failed:").map(str::trim).unwrap_or(t);
            (!t.is_empty()).then(|| t.to_string())
        });
    let reason = failure_reason(raw_reason);
    let partial_side_effects = had_tools
        || err_row
            .failure
            .as_ref()
            .is_some_and(|f| f.partial || f.tool_count.unwrap_or(0) > 0)
        || turn_msgs
            .iter()
            .any(|m| m.role == "tool" || !m.tool_events.is_empty());
    let retryable = err_row.failure.as_ref().and_then(|f| f.failure_retryable);
    Some(AuthoritativeTurnState::Failed {
        reason,
        retryable,
        partial_side_effects,
    })
}

pub(super) fn replied_user_ids(chat: &DirectChatRecord) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen_reply = false;
    for m in chat.messages.iter().rev() {
        if m.role == "assistant" || is_turn_error_row(m) {
            seen_reply = true;
        } else if m.role == "user" && seen_reply {
            out.push(m.id.clone());
        }
    }
    out
}

pub(super) fn user_row_matches_intent(
    u: &UnifiedMessage,
    i: &OutboundIntent,
    i_adm: Option<&str>,
) -> bool {
    let wire = i.payload.wire_id.as_str();
    u.role == "user"
        && (u.submission_id.as_deref() == Some(wire)
            || u.client_id.as_deref() == Some(wire)
            || (i_adm.is_some() && u.admission_id.as_deref() == i_adm))
}

pub(super) fn user_row_conflicts_intent(
    u: &UnifiedMessage,
    i: &OutboundIntent,
    i_adm: Option<&str>,
    replied_ids: &[String],
) -> bool {
    if user_row_matches_intent(u, i, i_adm) {
        return false;
    }
    let exp_txt = i.payload.text.trim();
    u.submission_id.is_some()
        || u.client_id.is_some()
        || (i_adm.is_some() && u.admission_id.is_some())
        || (!exp_txt.is_empty() && u.text.trim() != exp_txt)
        || replied_ids.iter().any(|id| id == &u.id)
}

fn turn_start_for(
    chat: &DirectChatRecord,
    intent: Option<&OutboundIntent>,
    real_adm: Option<&str>,
    replied_ids: &[String],
) -> usize {
    if let Some(i) = intent {
        if let Some(at) = chat
            .messages
            .iter()
            .rposition(|m| user_row_matches_intent(m, i, real_adm))
        {
            return at + 1;
        }
        return match chat.messages.iter().rposition(|m| m.role == "user") {
            Some(at)
                if !user_row_conflicts_intent(&chat.messages[at], i, real_adm, replied_ids) =>
            {
                at + 1
            }
            _ => chat.messages.len(),
        };
    }
    if let Some(adm) = real_adm {
        if let Some(at) = chat
            .messages
            .iter()
            .rposition(|m| m.role == "user" && m.admission_id.as_deref() == Some(adm))
        {
            return at + 1;
        }
    }
    match chat.messages.iter().rposition(|m| m.role == "user") {
        Some(at) => {
            let u = &chat.messages[at];
            if real_adm.is_some()
                && u.admission_id.is_some()
                && u.admission_id.as_deref() != real_adm
            {
                chat.messages.len()
            } else {
                at + 1
            }
        }
        None => 0,
    }
}

fn turn_has_outcome(chat: &DirectChatRecord, start: usize) -> bool {
    chat.messages[start..]
        .iter()
        .any(|m| m.role == "assistant" || is_turn_error_row(m))
}

pub(super) fn unknown_send_wire<'a>(
    chat: &'a DirectChatRecord,
    real_adm: Option<&str>,
    intent: Option<&'a OutboundIntent>,
) -> Option<&'a str> {
    if real_adm.is_some() {
        return None;
    }
    if let Some(i) = intent {
        return Some(i.payload.wire_id.as_str());
    }
    chat.messages
        .iter()
        .rfind(|m| {
            m.role == "user"
                && m.is_outgoing
                && is_provisional(m)
                && m.delivery_status.as_deref() == Some(STATUS_PENDING)
        })
        .map(|m| m.submission_id.as_deref().unwrap_or(""))
}

pub(super) fn has_unknown_send_correlation(
    chat: &DirectChatRecord,
    snap_msgs: &[UnifiedMessage],
    replayed: &[(Option<i64>, GatewayEvent)],
    wire: &str,
) -> bool {
    if wire.is_empty() {
        return false;
    }
    let matches_wire = |m: &UnifiedMessage| {
        m.role == "user"
            && (m.submission_id.as_deref() == Some(wire) || m.client_id.as_deref() == Some(wire))
    };
    snap_msgs.iter().any(matches_wire)
        || chat
            .messages
            .iter()
            .any(|m| !is_provisional(m) && matches_wire(m))
        || replayed.iter().any(|(_, ev)| {
            matches!(
                ev,
                GatewayEvent::MessageComplete { receipt, .. }
                    if receipt.submission_id.as_deref() == Some(wire)
            )
        })
}

pub(super) fn trim_prior_turn_replay<'a>(
    replayed: &'a [(Option<i64>, GatewayEvent)],
    exp_adm: Option<&str>,
    exp_wire: Option<&str>,
    matched_user_seq: Option<i64>,
) -> &'a [(Option<i64>, GatewayEvent)] {
    let cutoff = replayed.iter().rposition(|(_, ev)| {
        let GatewayEvent::MessageComplete { receipt: r, .. } = ev else {
            return false;
        };
        exp_adm.is_some_and(|ea| r.admission_id.as_deref().is_some_and(|ra| ra != ea))
            || exp_wire.is_some_and(|ew| r.submission_id.as_deref().is_some_and(|rs| rs != ew))
            || matched_user_seq.is_some_and(|useq| {
                r.user_row_id.is_some_and(|u| u != useq)
                    || r.assistant_row_id.is_some_and(|a| a <= useq)
            })
    });
    match cutoff {
        Some(idx) => &replayed[idx + 1..],
        None => replayed,
    }
}

pub(super) struct UnreceiptedCheck<'a> {
    pub(super) chat: &'a DirectChatRecord,
    pub(super) snap_msgs: &'a [UnifiedMessage],
    pub(super) replayed: &'a [(Option<i64>, GatewayEvent)],
    pub(super) intent: Option<&'a OutboundIntent>,
    pub(super) real_adm: Option<&'a str>,
    pub(super) events_since_failed: bool,
    pub(super) usable_snap: bool,
    pub(super) snap_ok: bool,
    pub(super) resume_idle: bool,
}

pub(super) fn unreceipted_guard_blocks(ctx: &UnreceiptedCheck<'_>) -> bool {
    if ctx.events_since_failed && !ctx.usable_snap {
        return true;
    }
    if let Some(u_wire) = unknown_send_wire(ctx.chat, ctx.real_adm, ctx.intent) {
        if !has_unknown_send_correlation(ctx.chat, ctx.snap_msgs, ctx.replayed, u_wire) {
            return true;
        }
    }
    if let Some(i) = ctx.intent {
        let wire = i.payload.wire_id.as_str();
        let evs = if ctx.snap_ok {
            trim_prior_turn_replay(ctx.replayed, ctx.real_adm, Some(wire), None)
        } else {
            &[]
        };
        if evs.is_empty() && !has_open_buffers(ctx.chat) {
            let replied = replied_user_ids(ctx.chat);
            let snap_has_i = ctx.snap_msgs.iter().any(|m| {
                m.role == "user" && !user_row_conflicts_intent(m, i, ctx.real_adm, &replied)
            });
            let chat_has_i = ctx.chat.messages.iter().any(|m| {
                m.role == "user" && !user_row_conflicts_intent(m, i, ctx.real_adm, &replied)
            });
            if (!ctx.snap_msgs.is_empty() && !snap_has_i)
                || (ctx.resume_idle && !chat_has_i && !snap_has_i)
            {
                return true;
            }
        }
    }
    false
}
