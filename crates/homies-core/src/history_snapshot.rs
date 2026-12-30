//! Merge transcript rows without replacing active local turns.

use super::*;

const RECONCILE_WINDOW_SECS: i64 = 600;
fn has_stream_buffers(c: &DirectChatRecord) -> bool {
    !c.streaming_text.is_empty() || !c.streaming_thinking.is_empty() || !c.tool_events.is_empty()
}

/// While a local turn is actively admitted or streaming, open-turn reply rows stay on the stream.
fn holds_open_turn(c: &DirectChatRecord, epoch_chg: bool) -> bool {
    let active_buf = has_stream_buffers(c) && (c.running || c.active_admission_id.is_some());
    let active_adm = c.active_admission_id.is_some() || c.run_id.is_some();
    active_buf || (!epoch_chg && c.running && active_adm)
}

fn trim_str(value: Option<&Value>) -> Option<&str> {
    let s = value?.as_str()?.trim();
    (!s.is_empty()).then_some(s)
}

fn get_str<'a>(info: Option<&'a Value>, snap: &'a Value, key: &str) -> Option<&'a str> {
    info.and_then(|v| trim_str(v.get(key)))
        .or_else(|| trim_str(snap.get(key)))
}

fn pick_i64(info: Option<&Value>, snap: &Value, key: &str) -> Option<i64> {
    snap.get(key).or_else(|| info?.get(key))?.as_i64()
}

fn durable_row_seq(msg: &UnifiedMessage) -> Option<i64> {
    msg.id.strip_prefix("row:")?.parse().ok()
}

fn matches_server_row(local: &UnifiedMessage, srv: &UnifiedMessage) -> bool {
    let same_key = local.role == srv.role
        && [&local.submission_id, &local.client_id]
            .into_iter()
            .flatten()
            .filter(|k| !k.is_empty())
            .any(|k| srv.submission_id.as_ref() == Some(k) || srv.client_id.as_ref() == Some(k));
    let dt = local
        .timestamp
        .saturating_sub(srv.timestamp)
        .saturating_abs();
    let close = local.timestamp == 0 || srv.timestamp == 0 || dt <= RECONCILE_WINDOW_SECS;
    let t = srv.text.trim();
    let twin = !t.is_empty()
        && is_provisional(local)
        && local.role == "user"
        && srv.role == "user"
        && local.text.trim() == t
        && close;
    local.id == srv.id || same_key || twin
}

fn newer_turn_split_index(messages: &[UnifiedMessage], parsed: &[UnifiedMessage]) -> Option<usize> {
    let max_row = parsed.iter().filter_map(durable_row_seq).max();
    let covered = |m: &UnifiedMessage| {
        parsed.iter().any(|r| matches_server_row(m, r))
            || (!is_provisional(m)
                && match (durable_row_seq(m), max_row) {
                    (Some(seq), Some(max_seq)) => seq <= max_seq,
                    _ => m.role == "user",
                })
    };
    (0..messages.len()).find(|&i| messages[i].role == "user" && !messages[i..].iter().any(covered))
}

pub(super) fn merge_scoped_history(
    chat: &mut DirectChatRecord,
    parsed: Vec<UnifiedMessage>,
    epoch_chg: bool,
) {
    let tail = newer_turn_split_index(&chat.messages, &parsed)
        .map(|i| chat.messages.drain(i..).collect::<Vec<_>>())
        .unwrap_or_default();
    let hold = tail.is_empty() && holds_open_turn(chat, epoch_chg);
    merge_history(&mut chat.messages, parsed, hold);
    if !tail.is_empty() {
        chat.messages.extend(tail);
        sort_messages(&mut chat.messages);
    }
}

fn has_active_local_turn(c: &DirectChatRecord, parsed: Option<&[UnifiedMessage]>) -> bool {
    let unconfirmed = |m: &UnifiedMessage| {
        m.is_outgoing
            && is_provisional(m)
            && m.delivery_status.as_deref() != Some(STATUS_FAILED)
            && !parsed.is_some_and(|rows| rows.iter().any(|r| matches_server_row(m, r)))
    };
    has_stream_buffers(c)
        || c.active_admission_id.is_some()
        || c.run_id.is_some()
        || (c.running && c.messages.iter().any(unconfirmed))
}

fn snapshot_is_stale(
    chat: &DirectChatRecord,
    info: Option<&Value>,
    snap: &Value,
    epoch_chg: bool,
    gen_val: Option<i64>,
    seq: Option<i64>,
    parsed: Option<&[UnifiedMessage]>,
) -> bool {
    let g_old = gen_val.is_some_and(|v| v < chat.execution_generation);
    let s_old = seq.is_some_and(|v| v < chat.last_event_seq);
    let run_done = get_str(info, snap, "run_id")
        .is_some_and(|r| Some(r) == chat.last_completed_run.as_deref());
    if (!epoch_chg && (g_old || s_old)) || run_done {
        return true;
    }
    let local_max = chat.messages.iter().filter_map(durable_row_seq).max();
    let Some(rows) = parsed else {
        return pick_i64(info, snap, "message_count") == Some(0) && local_max.is_some();
    };
    if rows
        .iter()
        .filter_map(durable_row_seq)
        .max()
        .zip(local_max)
        .is_some_and(|(s, l)| s < l)
    {
        return true;
    }
    let is_reply = |m: &UnifiedMessage| m.role == "assistant" || m.event_kind == "turn.failed";
    if newer_turn_split_index(&chat.messages, rows)
        .is_some_and(|i| chat.messages[i + 1..].iter().any(is_reply))
    {
        return true;
    }
    let tail_u = rows.last().filter(|r| r.role == "user");
    let pos = tail_u.and_then(|u| chat.messages.iter().rposition(|m| matches_server_row(m, u)));
    !chat.running && pos.is_some_and(|p| chat.messages[p + 1..].iter().any(is_reply))
}

/// Apply a `session.resume` snapshot: hydrate session info and identity without corrupting
/// map keys or clobbering active streams, admissions, or newer turns. Returns whether rows merged.
pub(crate) fn apply_resume_snapshot(chat: &mut DirectChatRecord, snap: &Value) -> bool {
    let info = snap.get("info").filter(|v| v.is_object());
    let epoch = get_str(info, snap, "replay_epoch");
    let prev_ep = chat.replay_epoch.as_deref();
    let epoch_chg = prev_ep.zip(epoch).is_some_and(|(a, b)| a != b);
    let gen_val = pick_i64(info, snap, "execution_generation");
    let seq = pick_i64(info, snap, "last_seq").or_else(|| pick_i64(info, snap, "latest_seq"));
    let rows = snap
        .get("messages")
        .and_then(Value::as_array)
        .filter(|r| !r.is_empty());
    let parsed = rows.map(|items| parse_history_rows(&chat.conversation_id, items));
    let stale = snapshot_is_stale(chat, info, snap, epoch_chg, gen_val, seq, parsed.as_deref());
    let active = has_active_local_turn(chat, parsed.as_deref());

    let stored_sid = get_str(info, snap, "stored_session_id");
    let top_sid = trim_str(snap.get("session_id"));
    let info_sid = trim_str(info.and_then(|i| i.get("session_id")));
    let live_sid = top_sid
        .filter(|t| Some(*t) != stored_sid || info_sid.is_none())
        .or(info_sid)
        .or(top_sid);
    if let Some(s) = stored_sid {
        let had_rt_in_sid = !chat.session_id.trim().is_empty() && chat.session_id != s;
        if live_sid.is_none() && chat.runtime_session_id.is_none() && had_rt_in_sid {
            chat.runtime_session_id = Some(chat.session_id.clone());
        }
        let cur = chat.session_id.as_str();
        let staged = cur.trim().is_empty()
            || chat.runtime_session_id.as_deref() == Some(cur)
            || live_sid == Some(cur);
        if !stale || staged {
            chat.session_id = s.to_string();
        }
    }
    if let Some(live) = live_sid {
        let cur_rt = chat.runtime_session_id.as_deref();
        let keep_rt = active && stored_sid == Some(live) && cur_rt.is_some_and(|rt| rt != live);
        if (!stale && !keep_rt) || cur_rt.is_none() {
            chat.runtime_session_id = Some(live.to_string());
        }
    }
    if let Some(g) = gen_val.filter(|&g| (epoch_chg && !active) || g > chat.execution_generation) {
        chat.execution_generation = g;
    }
    if let Some(ep) = epoch.filter(|_| !stale || chat.replay_epoch.is_none()) {
        chat.replay_epoch = Some(ep.to_string());
    }
    if let Some(s) = seq.filter(|&s| (epoch_chg && !active) || s > chat.last_event_seq) {
        chat.last_event_seq = s;
    }
    for (slot, key) in [
        (&mut chat.model, "model"),
        (&mut chat.provider, "provider"),
        (&mut chat.reasoning_effort, "reasoning_effort"),
    ] {
        if let Some(v) = get_str(info, snap, key).filter(|_| !stale || slot.is_none()) {
            *slot = Some(v.to_string());
        }
    }
    let no_title = chat.title.trim().is_empty();
    if let Some(t) = get_str(info, snap, "title").filter(|_| !stale || no_title) {
        chat.title = t.to_string();
    }
    let run_flag = info
        .and_then(|i| i.get("running"))
        .and_then(Value::as_bool)
        .or_else(|| snap.get("running").and_then(Value::as_bool));
    if let Some(run) = run_flag.filter(|&r| !stale && (r || !active)) {
        chat.running = run;
    }

    let Some(parsed_rows) = parsed else {
        return false;
    };
    let reach = rows.map_or(0, Vec::len) as u32;
    merge_scoped_history(chat, parsed_rows, epoch_chg);
    let total = pick_i64(info, snap, "message_count").unwrap_or(0).max(0) as u64;
    chat.history_offset = chat.history_offset.max(reach);
    if !stale && reach >= chat.history_offset {
        chat.has_more = total > u64::from(chat.history_offset);
    }
    true
}
