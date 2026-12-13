//! Validate session identity and freshness before applying remote state.

use super::*;

pub(super) struct ChatBaseline {
    pub(super) session_id: String,
    pub(super) profile: Option<String>,
    pub(super) gw_profile: Option<String>,
    pub(super) expected_epoch: Option<String>,
    generation: i64,
    pub(super) last_seq: i64,
    pub(super) admission_id: Option<String>,
    run_id: Option<String>,
    user_turns: usize,
}

impl ChatBaseline {
    pub(super) fn capture(st: &AppState, chat: &DirectChatRecord, ws: &GatewayConnection) -> Self {
        let gw = st.gateways.get(&chat.gateway_id);
        let expected_epoch = chat
            .replay_epoch
            .clone()
            .or_else(|| gw.and_then(|g| g.replay_epoch.clone()))
            .or_else(|| ws.ready_payload().replay_epoch.clone());
        Self {
            session_id: chat.session_id.clone(),
            profile: chat.profile.clone(),
            gw_profile: gw.and_then(|g| g.profile_id.clone()),
            expected_epoch,
            generation: chat.execution_generation,
            last_seq: chat.last_event_seq,
            admission_id: chat.active_admission_id.clone(),
            run_id: chat.run_id.clone(),
            user_turns: chat.messages.iter().filter(|m| m.role == "user").count(),
        }
    }
}

pub(super) fn is_active_send_intent(i: &OutboundIntent) -> bool {
    i.kind == OutboundIntentKind::DirectSend
        && matches!(
            i.payload.status,
            OutboundIntentStatus::Submitting
                | OutboundIntentStatus::Queued
                | OutboundIntentStatus::Admitted
        )
}

pub(super) fn real_intent_adm(i: &OutboundIntent) -> Option<String> {
    i.payload
        .admission_id
        .as_ref()
        .filter(|a| *a != &i.payload.wire_id)
        .cloned()
}

pub(super) fn latest_active_intent(
    st: &AppState,
    conv: &str,
    chat: &DirectChatRecord,
) -> Option<OutboundIntent> {
    let last_sub = chat
        .messages
        .iter()
        .rfind(|m| m.role == "user")
        .and_then(|m| m.submission_id.as_deref());
    st.open_intents
        .values()
        .filter(|i| is_active_send_intent(i) && st.resolve_direct_id(&i.conversation_id) == conv)
        .max_by_key(|i| {
            (
                Some(i.payload.wire_id.as_str()) == last_sub,
                chat.active_admission_id.is_some()
                    && i.payload.admission_id == chat.active_admission_id,
                i.updated_at,
            )
        })
        .cloned()
}

pub(super) fn snap_field<'a>(snap: &'a Value, key: &str) -> Option<&'a Value> {
    snap.get(key).filter(|v| !v.is_null()).or_else(|| {
        snap.get("info")
            .and_then(|i| i.get(key))
            .filter(|v| !v.is_null())
    })
}

pub(super) fn snap_str(snap: &Value, key: &str) -> Option<String> {
    snap_field(snap, key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(super) fn snap_i64(snap: &Value, key: &str) -> Option<i64> {
    snap_field(snap, key).and_then(Value::as_i64)
}

pub(super) fn resume_seq(snap: &Value) -> Option<i64> {
    "last_seq|latest_seq|last_sequence|event_seq"
        .split('|')
        .find_map(|k| snap_i64(snap, k))
}

fn other_chat_owns(st: &AppState, conv: &str, gw: &str, sid: &str) -> bool {
    st.direct_chats.iter().any(|(cid, o)| {
        cid != conv
            && same_backend(&st.gateways, &o.gateway_id, gw)
            && (o.session_id == sid || o.runtime_session_id.as_deref() == Some(sid))
    })
}

pub(super) fn snapshot_matches_chat(
    snap: &Value,
    st: &AppState,
    conv: &str,
    chat: &DirectChatRecord,
    gw_prof: Option<&str>,
    pin_rt: bool,
) -> bool {
    let stored = snap_str(snap, "stored_session_id").or_else(|| {
        [snap.get("ref"), snap.get("info").and_then(|i| i.get("ref"))]
            .into_iter()
            .flatten()
            .find_map(|r| r.get("session_id").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });
    if stored
        .as_deref()
        .is_some_and(|s| s != chat.session_id && Some(s) != chat.runtime_session_id.as_deref())
    {
        return false;
    }
    if let Some(sid) = snap_str(snap, "session_id") {
        if other_chat_owns(st, conv, &chat.gateway_id, &sid) {
            return false;
        }
        if pin_rt
            && chat
                .runtime_session_id
                .as_deref()
                .is_some_and(|rt| sid != rt && sid != chat.session_id)
        {
            return false;
        }
    }
    if let Some(prof) = snap_str(snap, "profile") {
        match chat.profile.as_deref() {
            Some(exp) if prof != exp => return false,
            None if prof != "default" && Some(prof.as_str()) != gw_prof => return false,
            _ => {}
        }
    }
    true
}

pub(super) fn is_stale_snapshot(snap: &Value, min_gen: i64, min_seq: i64) -> bool {
    snap_i64(snap, "execution_generation").is_some_and(|g| g < min_gen)
        || resume_seq(snap).is_some_and(|s| s < min_seq)
}

pub(super) fn chat_advanced(chat: &DirectChatRecord, base: &ChatBaseline) -> bool {
    chat.last_event_seq > base.last_seq
        || chat.execution_generation > base.generation
        || (chat.active_admission_id != base.admission_id && chat.active_admission_id.is_some())
        || (chat.run_id != base.run_id && chat.run_id.is_some())
        || chat.messages.iter().filter(|m| m.role == "user").count() > base.user_turns
}

pub(super) fn has_newer_turn(
    st: &AppState,
    conv: &str,
    chat: &DirectChatRecord,
    i: &OutboundIntent,
) -> bool {
    let wire = i.payload.wire_id.as_str();
    let pos = chat
        .messages
        .iter()
        .rposition(|m| m.submission_id.as_deref() == Some(wire));
    if pos.is_some_and(|idx| chat.messages[idx + 1..].iter().any(|m| m.role == "user")) {
        return true;
    }
    st.open_intents.values().any(|o| {
        if o.intent_id == i.intent_id
            || !is_active_send_intent(o)
            || st.resolve_direct_id(&o.conversation_id) != conv
        {
            return false;
        }
        let o_pos = chat
            .messages
            .iter()
            .rposition(|m| m.submission_id.as_deref() == Some(o.payload.wire_id.as_str()));
        let owns_adm = chat.active_admission_id.is_some()
            && o.payload.admission_id == chat.active_admission_id;
        match (pos, o_pos) {
            (Some(a), Some(b)) => b > a,
            (None, Some(_)) => o.updated_at >= i.updated_at,
            _ => owns_adm && o.updated_at >= i.updated_at,
        }
    })
}

pub(super) fn check_receipt(
    r: &PromptReceipt,
    st: &AppState,
    conv: &str,
    live_sid: Option<&str>,
    exp_adm: Option<&str>,
    intent: Option<&OutboundIntent>,
) -> (bool, Option<String>) {
    let Some(chat) = st.direct_chats.get(conv) else {
        return (false, None);
    };
    let wire = intent.map(|i| i.payload.wire_id.as_str());
    if exp_adm.is_some_and(|e| r.admission_id.as_deref().is_some_and(|a| a != e)) {
        return (false, None);
    }
    if wire.is_some_and(|w| r.submission_id.as_deref().is_some_and(|s| s != w)) {
        return (false, None);
    }
    if r.execution_generation
        .is_some_and(|g| g < chat.execution_generation)
        && (live_sid.is_some() || r.submission_id.as_deref() != wire)
    {
        return (false, None);
    }
    let Some(rsid) = r.session_id.as_deref() else {
        return (true, None);
    };
    if other_chat_owns(st, conv, &chat.gateway_id, rsid) {
        return (false, None);
    }
    if rsid == chat.session_id
        || Some(rsid) == chat.runtime_session_id.as_deref()
        || live_sid == Some(rsid)
    {
        return (true, None);
    }
    let staged = chat.runtime_session_id.is_none()
        || chat.runtime_session_id.as_deref() == Some(chat.session_id.as_str());
    if live_sid.is_none() && staged && wire.is_some() && r.submission_id.as_deref() == wire {
        (true, Some(rsid.to_string()))
    } else {
        (false, None)
    }
}
