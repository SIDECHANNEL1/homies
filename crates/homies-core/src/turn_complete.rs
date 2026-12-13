//! Turn lifecycle of a direct chat: opening a turn, admitting its live events, and sealing it.
//!
//! Every way a turn can end (`message.complete` with any status, a terminal `run.status`, a
//! session row that stopped running, a reconnect) goes through one sealing path, so the chat
//! never keeps `running` or streamed text past the end of a turn, and the reply is never
//! dropped or duplicated.

use std::time::{SystemTime, UNIX_EPOCH};

use homies_hermes::TurnReceipt;
use sha2::{Digest, Sha256};

use crate::dto_views::{TurnFailureView, UnifiedMessage};
use crate::history_parse::row_message_id;
use crate::message_merge::{
    is_provisional, mark_submission_sent, next_seq, upsert_message, GENERIC_SENDER, LIVE_ID_PREFIX,
};
use crate::state::DirectChatRecord;

/// `event_kind` of the row that tells the user why a turn left no reply.
pub(crate) const TURN_ERROR_KIND: &str = "turn.failed";
/// Id marker of that row; a row whose prompt is still provisional carries it after
/// `LIVE_ID_PREFIX` so it keeps provisional order.
const TURN_ERROR_MARK: &str = "turn-error:";
/// Id marker of the live row of a turn sealed without a completion.
const OPEN_TURN_MARK: &str = ":open:";
const UNKNOWN_FAILURE: &str = "the gateway reported an error without details";
/// How long after a turn began an idle session row is not believed: one fleet sync period,
/// the longest a session list fetched before the turn can take to arrive.
const STALE_ROW_GRACE_SECS: i64 = 10;

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// A `run.status` after which no further event of that run is expected.
pub(crate) fn is_terminal_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "completed"
            | "complete"
            | "done"
            | "idle"
            | "failed"
            | "error"
            | "cancelled"
            | "canceled"
            | "interrupted"
            | "aborted"
            | "stopped"
    )
}

/// A turn or run status that reports a failure (as opposed to finishing or being stopped).
pub(crate) fn is_failed_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "failed" | "error"
    )
}

/// A turn or run status that reports an interruption or cancellation.
pub(crate) fn is_interrupted_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "interrupted" | "cancelled" | "canceled" | "aborted" | "stopped"
    )
}

/// The reason to show for a failed turn: the gateway's own words when it sent any.
pub(crate) fn failure_reason(detail: Option<String>) -> String {
    detail
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| UNKNOWN_FAILURE.to_string())
}

/// An explicit diagnostic on message.complete is an error unless the user stopped the turn.
/// A run.status detail, by contrast, is only diagnostic when its status indicates failure.
pub(crate) fn completion_error(status: &str, error: Option<String>) -> Option<String> {
    if is_interrupted_status(status) {
        return None;
    }
    let error = error.filter(|text| !text.trim().is_empty());
    (error.is_some() || is_failed_status(status)).then(|| failure_reason(error))
}

/// A turn began (`message.start`). Returns false for a start that must not reopen the chat:
/// a replay naming the run this chat already sealed, or a repeat for the run already open.
pub(crate) fn begin_turn(chat: &mut DirectChatRecord, run_id: Option<&str>, now: i64) -> bool {
    if let Some(run) = run_id {
        let sealed = chat.last_completed_run.as_deref() == Some(run);
        let already_open = chat.running && chat.run_id.as_deref() == Some(run);
        if sealed || already_open {
            return false;
        }
    }
    follow_run(chat, run_id.map(str::to_string));
    chat.running = true;
    chat.updated_at = now;
    chat.streaming_thinking.clear();
    chat.streaming_text.clear();
    chat.tool_events.clear();
    true
}

/// Whether a live stream event (delta, tool call, interim text) may move this chat. An event
/// for a turn that is already over is refused, so it can never revive the indicator; an
/// accepted one keeps the turn open and makes the chat follow the run it names.
pub(crate) fn admit_live_event(chat: &mut DirectChatRecord, run_id: Option<&str>) -> bool {
    if !chat.accepts_live_run(run_id) {
        return false;
    }
    if run_id.is_some() && chat.run_id.as_deref() != run_id {
        follow_run(chat, run_id.map(str::to_string));
    }
    chat.running = true;
    true
}

/// Point the chat at `run`; the run it followed before is over and its late events are ignored.
fn follow_run(chat: &mut DirectChatRecord, run: Option<String>) {
    if let Some(previous) = std::mem::replace(&mut chat.run_id, run) {
        chat.last_completed_run = Some(previous);
    }
}

/// Start a new paragraph in a streamed reply, once.
pub(crate) fn push_segment_break(streamed: &mut String) {
    if !streamed.is_empty() && !streamed.ends_with("\n\n") {
        streamed.push_str("\n\n");
    }
}

/// Keep interim assistant text (`message.interim`) that no delta carried, so a turn that ends
/// without a final text still has it. Returns whether the streamed reply grew.
pub(crate) fn append_interim(
    chat: &mut DirectChatRecord,
    text: &str,
    already_streamed: bool,
) -> bool {
    let text = text.trim();
    if already_streamed || text.is_empty() || chat.streaming_text.trim_end().ends_with(text) {
        return false;
    }
    push_segment_break(&mut chat.streaming_text);
    chat.streaming_text.push_str(text);
    chat.streaming_text.push_str("\n\n");
    true
}

/// Final text and identifiers of a finished turn.
pub(crate) struct TurnOutcome<'a> {
    pub text: String,
    pub reasoning: Option<String>,
    pub receipt: &'a TurnReceipt,
    pub now: i64,
    /// Why the turn failed, when it did; shown to the user if the turn left no reply text.
    pub error: Option<String>,
}

/// Seal the live stream into one assistant message and confirm the user row that started it.
///
/// The reply is the completion's text, else what was streamed (deltas and interim text). The
/// assistant message is upserted under the most durable id the event offers, so the same
/// completion delivered twice (or the same row arriving later through history) never
/// duplicates. A failed turn without any text leaves one notice row instead of an empty chat.
pub(crate) fn apply_turn_complete(chat: &mut DirectChatRecord, outcome: TurnOutcome<'_>) {
    finish_turn(chat, outcome, false);
}

/// End a turn that got no `message.complete`: like a completion with an empty receipt and the
/// streamed text. Does nothing (and returns false) when the chat has no open turn, so the
/// same terminal signal delivered twice changes nothing.
pub(crate) fn seal_open_turn(chat: &mut DirectChatRecord, error: Option<String>, now: i64) -> bool {
    let open = chat.running
        || !chat.streaming_text.is_empty()
        || !chat.streaming_thinking.is_empty()
        || !chat.tool_events.is_empty();
    if !open {
        follow_run(chat, None);
        return false;
    }
    let outcome = TurnOutcome {
        text: String::new(),
        reasoning: None,
        receipt: &TurnReceipt::default(),
        now,
        error,
    };
    finish_turn(chat, outcome, true);
    true
}

/// A session row says the session is idle: end the open turn, keeping what it streamed.
///
/// An idle `session.list` row alone is never enough while an admission is non-terminal; a list
/// fetched right after turn start is also left to the next sync.
pub(crate) fn seal_on_idle_row(chat: &mut DirectChatRecord, now: i64) -> bool {
    if chat.active_admission_id.is_some() {
        return false;
    }
    let just_began = chat.running && (0..STALE_ROW_GRACE_SECS).contains(&(now - chat.updated_at));
    !just_began && seal_open_turn(chat, None, now)
}

fn finish_turn(chat: &mut DirectChatRecord, outcome: TurnOutcome<'_>, unconfirmed: bool) {
    let TurnOutcome {
        text,
        reasoning,
        receipt,
        now,
        error,
    } = outcome;
    chat.running = false;
    if receipt.admission_id.is_none()
        || chat.active_admission_id.as_deref() == receipt.admission_id.as_deref()
    {
        chat.active_admission_id = None;
    }
    follow_run(chat, None);
    let streamed = std::mem::take(&mut chat.streaming_text);
    let final_text = if text.trim().is_empty() {
        streamed.trim_end().to_string()
    } else {
        text
    };
    let streamed_thinking = std::mem::take(&mut chat.streaming_thinking);
    let final_reasoning = reasoning.or(Some(streamed_thinking).filter(|t| !t.is_empty()));
    let tools = std::mem::take(&mut chat.tool_events);

    confirm_user_row(chat, receipt);

    let tool_count = tools.len() as u32;
    if !final_text.is_empty() || !tools.is_empty() {
        let (id, seq) = match (&receipt.message_id, receipt.assistant_row_id) {
            _ if unconfirmed => {
                let sid = &chat.session_id;
                let hash = content_hash(chat, &final_text);
                (
                    format!("{LIVE_ID_PREFIX}{sid}{OPEN_TURN_MARK}{hash}"),
                    next_seq(&chat.messages),
                )
            }
            (Some(id), row) => (id.clone(), row.unwrap_or_else(|| next_seq(&chat.messages))),
            (None, Some(row)) => (row_message_id(row), row),
            (None, None) => (
                format!("{LIVE_ID_PREFIX}{}", turn_key(chat, receipt, &final_text)),
                next_seq(&chat.messages),
            ),
        };
        // A row this turn already produced keeps its place and time: a repeat changes nothing.
        let known = chat.messages.iter().find(|m| m.id == id);
        let (seq, timestamp) = match known {
            Some(row) if row.timestamp == 0 => (seq, now),
            Some(row) if receipt.assistant_row_id.is_none() => (row.seq, row.timestamp),
            Some(row) => (seq, row.timestamp),
            None => (seq, now),
        };
        if known.is_none() {
            chat.updated_at = now;
        }
        if !final_text.is_empty() {
            chat.last_preview = Some(final_text.clone());
        }
        let mut message = UnifiedMessage {
            id,
            conversation_id: chat.conversation_id.clone(),
            seq,
            role: "assistant".to_string(),
            sender_name: chat
                .profile
                .clone()
                .unwrap_or_else(|| GENERIC_SENDER.to_string()),
            text: final_text.clone(),
            reasoning: final_reasoning,
            tool_events: tools,
            timestamp,
            event_kind: "message.assistant".to_string(),
            admission_id: receipt.admission_id.clone(),
            ..UnifiedMessage::default()
        };
        if !unconfirmed {
            retire_stand_ins(chat, &mut message);
        }
        upsert_message(&mut chat.messages, message);
    }
    if let Some(notice) = error
        .filter(|_| final_text.is_empty())
        .and_then(|reason| failure_notice(chat, receipt, &reason, now, tool_count))
    {
        chat.last_preview = Some(notice.text.clone());
        chat.updated_at = now;
        upsert_message(&mut chat.messages, notice);
    }
}

/// Index of the first row after the newest user row: where the current turn's replies sit.
fn turn_start(messages: &[UnifiedMessage]) -> usize {
    messages
        .iter()
        .rposition(|m| m.role == "user")
        .map_or(0, |at| at + 1)
}

fn is_turn_error(msg: &UnifiedMessage) -> bool {
    matches!(msg.event_kind.as_str(), TURN_ERROR_KIND | "service")
        && msg.id.contains(TURN_ERROR_MARK)
}

/// A completion replaces what an earlier seal of the same turn left behind: the partial reply
/// it continues, and the notice shown in place of a reply. Their detail moves to `message`.
fn retire_stand_ins(chat: &mut DirectChatRecord, message: &mut UnifiedMessage) {
    if message.text.is_empty() {
        return;
    }
    let mut at = turn_start(&chat.messages);
    while at < chat.messages.len() {
        let row = &chat.messages[at];
        let partial = row.id.starts_with(LIVE_ID_PREFIX)
            && row.id.contains(OPEN_TURN_MARK)
            && message.text.starts_with(row.text.as_str());
        if row.id == message.id || !(partial || is_turn_error(row)) {
            at += 1;
            continue;
        }
        let old = chat.messages.remove(at);
        if message.reasoning.is_none() {
            message.reasoning = old.reasoning;
        }
        if message.tool_events.is_empty() {
            message.tool_events = old.tool_events;
        }
    }
}

/// The row that tells the user why the turn left no reply; `None` when the turn already
/// shows it. It sits after the last transcript row, ahead of any later turn.
fn failure_notice(
    chat: &DirectChatRecord,
    receipt: &TurnReceipt,
    reason: &str,
    now: i64,
    tool_count: u32,
) -> Option<UnifiedMessage> {
    let text = format!("Turn failed: {reason}");
    let start = turn_start(&chat.messages);
    let shown = |m: &UnifiedMessage| is_turn_error(m) && m.text == text;
    if chat.messages[start..].iter().any(shown) {
        return None;
    }
    let key = turn_key(chat, receipt, &text);
    let prompt_confirmed = start > 0 && !is_provisional(&chat.messages[start - 1]);
    let anchor = chat
        .messages
        .iter()
        .rfind(|m| !is_provisional(m))
        .filter(|_| prompt_confirmed);
    let (id, seq, timestamp) = match anchor {
        Some(last) => (
            format!("{TURN_ERROR_MARK}{key}"),
            last.seq,
            now.max(last.timestamp.saturating_add(1)),
        ),
        None => (
            format!("{LIVE_ID_PREFIX}{TURN_ERROR_MARK}{key}"),
            next_seq(&chat.messages),
            now,
        ),
    };
    Some(UnifiedMessage {
        id,
        conversation_id: chat.conversation_id.clone(),
        seq,
        role: "system".to_string(),
        sender_name: GENERIC_SENDER.to_string(),
        text,
        timestamp,
        event_kind: TURN_ERROR_KIND.to_string(),
        failure: Some(TurnFailureView {
            failure_reason: Some(reason.to_owned()),
            partial: tool_count > 0,
            tool_count: (tool_count > 0).then_some(tool_count),
            ..Default::default()
        }),
        admission_id: receipt.admission_id.clone(),
        ..UnifiedMessage::default()
    })
}

/// Mark the optimistic user row of this turn as sent, binding it to its durable row when known.
fn confirm_user_row(chat: &mut DirectChatRecord, receipt: &TurnReceipt) {
    let user_row = receipt.user_row_id.map(|row| (row_message_id(row), row));
    let submission = receipt.submission_id.clone().or_else(|| {
        // Legacy gateways do not echo the submission: bind only an unambiguous pending row.
        let user_row_id = user_row.as_ref().map(|(id, _)| id.as_str())?;
        if chat.messages.iter().any(|m| m.id == user_row_id) {
            return None;
        }
        let mut pending = chat
            .messages
            .iter()
            .filter(|m| m.is_outgoing && is_provisional(m));
        let only = pending.next()?;
        if pending.next().is_some() {
            return None;
        }
        only.submission_id.clone()
    });
    if let Some(submission) = submission {
        mark_submission_sent(
            &mut chat.messages,
            &submission,
            receipt.admission_id.as_deref(),
            user_row,
        );
    }
}

/// Stable identity for a live row the gateway did not identify by transcript row.
fn turn_key(chat: &DirectChatRecord, receipt: &TurnReceipt, text: &str) -> String {
    let sid = &chat.session_id;
    match receipt.event_seq {
        Some(seq) => format!("{sid}:{seq}"),
        None => format!("{sid}:h:{}", content_hash(chat, text)),
    }
}

/// Hash of a reply with the turn it answers, so a repeated delivery maps to the same id while
/// an identical reply in a later turn does not.
fn content_hash(chat: &DirectChatRecord, text: &str) -> String {
    let turn = chat.messages.iter().filter(|m| m.role == "user").count();
    let mut hasher = Sha256::new();
    hasher.update((turn as u64).to_be_bytes());
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..8])
}

#[cfg(test)]
#[path = "turn_complete_test.rs"]
mod tests;
