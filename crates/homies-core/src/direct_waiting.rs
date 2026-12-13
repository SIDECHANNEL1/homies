//! Direct-chat waiting rows from live WS `ServerRequest` frames and Conduit `/waiting` polling.
//!
//! Live `srq-<n>` requests delivered over `hermes-gateway-v1` take precedence so interactive
//! approvals, clarifications, sudo prompts, and secrets work even without `conduit_push`.

use homies_hermes::{AgentEndpoint, ServerPromptKind, ServerPromptRequest, WaitingResponse};
use serde_json::{Map, Value};

use crate::dto_views::{WaitingItemKind, WaitingItemView};

#[path = "direct_waiting_projection.rs"]
mod projection;
use projection::{finalize_item, merge_http_peer};

/// Metadata key recording how a direct waiting card arrived.
pub(crate) const WAITING_TRANSPORT_KEY: &str = "transport";
/// Transport tag for cards materialized from live WS `srq-<n>` requests.
pub(crate) const WAITING_TRANSPORT_WS: &str = "ws_server_request";
/// Transport tag for cards polled from Conduit HTTP `/waiting`.
pub(crate) const WAITING_TRANSPORT_HTTP: &str = "conduit_http";

const INACTIVE_FLAGS: &[&str] = &[
    "expired",
    "is_expired",
    "cancelled",
    "canceled",
    "is_cancelled",
    "is_canceled",
    "completed",
    "resolved",
    "dismissed",
];
const INACTIVE_STATES: &[&str] = &[
    "expired",
    "timed_out",
    "timeout",
    "cancelled",
    "canceled",
    "completed",
    "complete",
    "resolved",
    "answered",
    "done",
    "dismissed",
    "closed",
];

/// Convert a live WS `ServerPromptRequest` (`srq-<n>`) into a [`WaitingItemView`].
pub fn server_request_to_waiting_item(
    ep: &AgentEndpoint,
    req: &ServerPromptRequest,
) -> WaitingItemView {
    server_request_to_waiting_item_for_gateway(&ep.id, &ep.display_name, req, None)
}

/// Convert a live WS `ServerPromptRequest` (`srq-<n>`) for `gateway_id` into a [`WaitingItemView`].
pub(crate) fn server_request_to_waiting_item_for_gateway(
    gateway_id: &str,
    gateway_label: &str,
    req: &ServerPromptRequest,
    execution_generation: Option<i64>,
) -> WaitingItemView {
    build_ws_item(gateway_id, gateway_label, req, execution_generation).0
}

/// Merge live WS `srq-<n>` waits and polled Conduit HTTP `/waiting` items without duplicates.
pub(crate) fn collect_ws_and_http_waiting(
    ep: &AgentEndpoint,
    live_requests: &[ServerPromptRequest],
    wr: Option<&WaitingResponse>,
    out: &mut Vec<WaitingItemView>,
) {
    let http_all = wr.map(|r| collect_http_all(ep, r)).unwrap_or_default();
    let mut ws_items = Vec::with_capacity(live_requests.len());
    for req in live_requests {
        let (mut item, mut active) = build_ws_item(&ep.id, &ep.display_name, req, None);
        let peer: Vec<&(WaitingItemView, bool)> = http_all
            .iter()
            .filter(|(h, _)| same_waiting_prompt(&item, h))
            .collect();
        if let [(h_item, h_active)] = peer.as_slice() {
            if !*h_active && h_item.metadata.as_object().is_some_and(is_inactive) {
                continue;
            }
            if let Some(h_map) = h_item.metadata.as_object() {
                let merged = merge_http_peer(req, h_map);
                (item, active) = build_ws_item(&ep.id, &ep.display_name, &merged, None);
            }
        }
        if active {
            ws_items.push(item);
        }
    }
    for (item, active) in http_all {
        if active && !ws_items.iter().any(|ws| same_waiting_prompt(ws, &item)) {
            out.push(item);
        }
    }
    out.extend(ws_items);
}

/// True when `req` matches a `RequestCancelled { request_id }` notification.
pub(crate) fn server_request_matches_id(req: &ServerPromptRequest, request_id: &str) -> bool {
    if request_id.is_empty() {
        return false;
    }
    let Some(map) = req.metadata.as_object() else {
        return req.id == request_id;
    };
    req.id == request_id
        || lookup(map, &["prompt_id"], true).as_deref() == Some(request_id)
        || lookup(map, &["request_id"], true).as_deref() == Some(request_id)
}

/// True when `item` on `gateway_id` matches a cancelled `request_id` or `srq-<n>` id.
pub(crate) fn matches_cancelled_request(
    item: &WaitingItemView,
    gateway_id: &str,
    request_id: &str,
) -> bool {
    item.gateway_id == gateway_id
        && !request_id.is_empty()
        && (item.id == request_id
            || item.id == format!("ws:{gateway_id}:{request_id}")
            || item.id == format!("direct:{gateway_id}:{request_id}")
            || ["server_request_id", "request_id", "prompt_id"]
                .iter()
                .any(|k| item.metadata.get(*k).and_then(Value::as_str) == Some(request_id)))
}

/// Collect direct-chat waiting items from a polled Conduit `/waiting` HTTP response.
#[cfg(test)]
fn collect_direct_waiting(
    ep: &AgentEndpoint,
    wr: &WaitingResponse,
    out: &mut Vec<WaitingItemView>,
) {
    collect_ws_and_http_waiting(ep, &[], Some(wr), out);
}

fn collect_http_all(ep: &AgentEndpoint, wr: &WaitingResponse) -> Vec<(WaitingItemView, bool)> {
    let mut items: Vec<(WaitingItemView, bool)> = Vec::new();
    let batches = [
        (true, None, "", &wr.waiting),
        (
            false,
            Some(WaitingItemKind::Approval),
            "Approval needed",
            &wr.approvals,
        ),
        (
            false,
            Some(WaitingItemKind::Clarify),
            "Clarification needed",
            &wr.clarify,
        ),
        (
            false,
            Some(WaitingItemKind::Clarify),
            "Question",
            &wr.questions,
        ),
    ];
    for (unified, fixed_kind, fixed_title, rows) in batches {
        for row in rows {
            let (kind, fb_title) = match fixed_kind {
                Some(k) => (k, fixed_title),
                None => match row.kind.as_deref() {
                    Some("approval") => (WaitingItemKind::Approval, "Approval needed"),
                    Some("question" | "clarify") => (WaitingItemKind::Clarify, "Question"),
                    _ => continue,
                },
            };
            let mut map = match serde_json::to_value(row) {
                Ok(Value::Object(m)) => m,
                _ => Map::new(),
            };
            let sid = first_session(&map);
            let profile = lookup(&map, &["profile", "profile_id"], true);
            let explicit_rid =
                lookup(&map, &["request_id"], true).or_else(|| row.id.as_deref().and_then(trim_id));
            let fb_key = if unified {
                sid.as_deref().unwrap_or("req")
            } else {
                "req"
            };
            let card_key = explicit_rid.as_deref().unwrap_or(fb_key);
            let base_id = format!("direct:{}:{card_key}", ep.id);
            let item_id = if items.iter().any(|(w, a)| *a && w.id == base_id) {
                profile
                    .as_deref()
                    .map_or(base_id, |p| format!("direct:{}:{p}:{card_key}", ep.id))
            } else {
                base_id
            };
            map.insert(
                WAITING_TRANSPORT_KEY.to_string(),
                Value::String(WAITING_TRANSPORT_HTTP.to_string()),
            );
            set_str(&mut map, "request_id", explicit_rid.as_deref());
            set_str(&mut map, "profile", profile.as_deref());
            if let Some(pid) = lookup(&map, &["prompt_id"], true) {
                map.insert("prompt_id".to_string(), Value::String(pid));
            }
            let texts = if unified {
                [
                    row.summary.as_deref(),
                    row.prompt.as_deref(),
                    row.question.as_deref(),
                ]
            } else {
                [
                    row.prompt.as_deref(),
                    row.summary.as_deref(),
                    row.question.as_deref(),
                ]
            };
            let inactive = is_inactive(&map);
            items.push(finalize_item(
                (item_id, kind, &ep.id, &ep.display_name, sid),
                map,
                (fb_title, &texts, &[], inactive),
            ));
        }
    }
    items
}

pub(crate) fn build_ws_item(
    gateway_id: &str,
    gateway_label: &str,
    req: &ServerPromptRequest,
    execution_generation: Option<i64>,
) -> (WaitingItemView, bool) {
    let (kind, fb_title) = match &req.kind {
        ServerPromptKind::Approval => (WaitingItemKind::Approval, "Approval needed"),
        ServerPromptKind::Clarify | ServerPromptKind::Other(_) => {
            (WaitingItemKind::Clarify, "Clarification needed")
        }
        ServerPromptKind::Sudo => (WaitingItemKind::Sudo, "Sudo password needed"),
        ServerPromptKind::Secret => (WaitingItemKind::Secret, "Secret input needed"),
    };
    let mut map = req.metadata.as_object().cloned().unwrap_or_default();
    let sid = first_session(&map);
    let explicit_pid = lookup(&map, &["prompt_id"], true);
    let explicit_rid = lookup(&map, &["request_id"], true);
    let prompt_id = explicit_pid
        .or_else(|| explicit_rid.clone())
        .unwrap_or_else(|| req.id.clone());
    let request_id = explicit_rid.unwrap_or_else(|| prompt_id.clone());
    let profile = lookup(&map, &["profile", "profile_id"], true);
    let inactive = !ws_kind_is_supported(req, &map) || is_inactive(&map);

    map.insert(
        WAITING_TRANSPORT_KEY.to_string(),
        Value::String(WAITING_TRANSPORT_WS.to_string()),
    );
    map.insert(
        "server_request_id".to_string(),
        Value::String(req.id.clone()),
    );
    map.insert("prompt_id".to_string(), Value::String(prompt_id));
    map.insert("request_id".to_string(), Value::String(request_id));
    set_str(&mut map, "profile", profile.as_deref());
    if let Some(gen_val) = execution_generation.or_else(|| {
        dec_of(&map)
            .and_then(|d| d.get("execution_generation"))
            .and_then(Value::as_i64)
    }) {
        map.entry("execution_generation".to_string())
            .or_insert_with(|| Value::from(gen_val));
    }
    let texts = [Some(req.prompt.as_str()), None, None];
    finalize_item(
        (
            format!("ws:{gateway_id}:{}", req.id),
            kind,
            gateway_id,
            gateway_label,
            sid,
        ),
        map,
        (fb_title, &texts, &req.options, inactive),
    )
}

fn same_waiting_prompt(ws: &WaitingItemView, http: &WaitingItemView) -> bool {
    if ws.gateway_id != http.gateway_id || ws.kind != http.kind {
        return false;
    }
    let ws_prof = ws.metadata.get("profile").and_then(Value::as_str);
    let http_prof = http.metadata.get("profile").and_then(Value::as_str);
    if ws_prof.zip(http_prof).is_some_and(|(a, b)| a != b) {
        return false;
    }
    let ws_srq = ws.metadata.get("server_request_id").and_then(Value::as_str);
    let ws_pid = ws.metadata.get("prompt_id").and_then(Value::as_str);
    let ws_rid = ws.metadata.get("request_id").and_then(Value::as_str);
    let http_rid = http.metadata.get("request_id").and_then(Value::as_str);
    let http_pid = http.metadata.get("prompt_id").and_then(Value::as_str);
    if [ws_rid, ws_pid]
        .into_iter()
        .flatten()
        .any(|w| [http_rid, http_pid].into_iter().flatten().any(|h| w == h))
    {
        return true;
    }
    let ws_has_id =
        ws_rid.is_some_and(|r| Some(r) != ws_srq) || ws_pid.is_some_and(|p| Some(p) != ws_srq);
    if (ws_has_id && (http_rid.is_some() || http_pid.is_some())) || ws_prof != http_prof {
        return false;
    }
    ws.session_id.is_some() && ws.session_id == http.session_id
}

fn is_inactive(map: &Map<String, Value>) -> bool {
    for obj in [dec_of(map), Some(map)].into_iter().flatten() {
        if INACTIVE_FLAGS
            .iter()
            .any(|k| obj.get(*k).and_then(Value::as_bool) == Some(true))
        {
            return true;
        }
        if ["expired_at", "cancelled_at", "canceled_at"]
            .iter()
            .any(|k| match obj.get(*k) {
                None | Some(Value::Null | Value::Bool(false)) => false,
                Some(Value::String(s)) => !s.trim().is_empty(),
                Some(_) => true,
            })
        {
            return true;
        }
        for key in ["status", "state"] {
            if let Some(st) = obj_only(obj, &[key], true) {
                if INACTIVE_STATES.contains(&st.to_ascii_lowercase().as_str()) {
                    return true;
                }
            }
        }
    }
    false
}

fn ws_kind_is_supported(req: &ServerPromptRequest, map: &Map<String, Value>) -> bool {
    match &req.kind {
        ServerPromptKind::Approval
        | ServerPromptKind::Clarify
        | ServerPromptKind::Sudo
        | ServerPromptKind::Secret => true,
        ServerPromptKind::Other(raw) => {
            raw.split(['.', '/', ':']).any(|seg| {
                matches!(
                    seg.trim().to_ascii_lowercase().as_str(),
                    "clarify" | "clarification" | "question" | "questions" | "ask" | "ask_user"
                )
            }) || lookup(map, &["kind", "type"], true).is_some_and(|k| {
                matches!(
                    k.to_ascii_lowercase().as_str(),
                    "clarify" | "clarification" | "question"
                )
            })
        }
    }
}

fn dec_of(map: &Map<String, Value>) -> Option<&Map<String, Value>> {
    map.get("decision").and_then(Value::as_object)
}

fn first_session(map: &Map<String, Value>) -> Option<String> {
    [Some(map), dec_of(map)]
        .into_iter()
        .flatten()
        .find_map(|m| {
            obj_only(m, &["session_id"], true).or_else(|| {
                m.get("session_ids")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.iter().find_map(|v| v.as_str().and_then(trim_id)))
            })
        })
}

fn set_str(map: &mut Map<String, Value>, key: &str, val: Option<&str>) {
    if let Some(s) = val {
        map.insert(key.to_string(), Value::String(s.to_string()));
    } else {
        map.remove(key);
    }
}

fn lookup(map: &Map<String, Value>, keys: &[&str], trimmed: bool) -> Option<String> {
    let dec = dec_of(map);
    keys.iter().find_map(|k| {
        [Some(map), dec]
            .into_iter()
            .flatten()
            .find_map(|m| obj_only(m, &[k], trimmed))
    })
}

fn obj_only(map: &Map<String, Value>, keys: &[&str], trimmed: bool) -> Option<String> {
    keys.iter().find_map(|k| {
        let s = map.get(*k)?.as_str()?;
        if trimmed {
            trim_id(s)
        } else {
            keep_text(Some(s))
        }
    })
}

fn trim_id(raw: &str) -> Option<String> {
    let s = raw.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn keep_text(raw: Option<&str>) -> Option<String> {
    raw.filter(|s| !s.trim().is_empty()).map(str::to_string)
}

#[cfg(test)]
#[path = "direct_waiting_test.rs"]
mod tests;
