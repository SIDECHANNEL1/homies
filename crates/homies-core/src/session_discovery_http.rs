//! Supplemental HTTP `GET /api/sessions` pagination for saturated canonical WS stored windows.

use std::collections::HashSet;

use homies_hermes::{GatewayHttpClient, HermesError, SessionListRow};
use serde_json::Value;

use crate::session_discovery::durable_session_id;

/// Page size for supplemental dashboard `GET /api/sessions` reads on saturated canonical windows.
const HTTP_SESSIONS_PAGE_LIMIT: u32 = 100;
/// Upper bound on supplemental `GET /api/sessions` pages per profile per sync pass.
const MAX_HTTP_SESSIONS_PAGES: usize = 25;
/// Established internal Hermes sources excluded when supplementing human-facing stored inventory.
const EXCLUDED_INTERNAL_SOURCES: &str = "kanban,tool,oneshot,api_server,subagent";

pub(crate) async fn fetch_supplemental_http_sessions(
    http: &GatewayHttpClient,
    profile: Option<&str>,
) -> (Vec<SessionListRow>, bool) {
    let mut collected = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut offset: u32 = 0;

    for _ in 0..MAX_HTTP_SESSIONS_PAGES {
        let val = match http
            .get_dashboard_sessions_page(
                profile,
                HTTP_SESSIONS_PAGE_LIMIT,
                offset,
                "recent",
                Some(EXCLUDED_INTERNAL_SOURCES),
            )
            .await
        {
            Ok(v) => v,
            Err(HermesError::HttpStatus {
                status: 404 | 405, ..
            }) => return (collected, true),
            Err(_) => return (collected, false),
        };
        let Some(obj) = val.as_object() else {
            return (collected, false);
        };
        if obj.get("ok").and_then(Value::as_bool) == Some(false)
            || !is_profile_storage_healthy(obj.get("storage"), profile)
        {
            return (collected, false);
        }
        let top_mismatch = profile.zip(
            obj.get("profile")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        );
        if top_mismatch.is_some_and(|(expected, actual)| actual != expected) {
            return (collected, false);
        }
        if obj
            .get("offset")
            .and_then(Value::as_u64)
            .is_some_and(|ro| ro != offset as u64)
        {
            return (collected, false);
        }
        let Some(arr) = obj.get("sessions").and_then(Value::as_array) else {
            return (collected, false);
        };
        let reported_total = obj.get("total").and_then(Value::as_u64);
        if arr.is_empty() {
            let more_expected = reported_total.is_some_and(|t| (offset as u64) < t);
            return (collected, !more_expected);
        }

        let mut raw_new_ids = 0usize;
        for raw_row in arr {
            let Ok(parsed) = serde_json::from_value::<SessionListRow>(raw_row.clone()) else {
                continue;
            };
            let sid = durable_session_id(&parsed);
            if sid.is_empty() || !seen_ids.insert(sid) {
                continue;
            }
            raw_new_ids += 1;
            if !is_authorized_human_row(raw_row, profile) {
                continue;
            }
            collected.push(parsed);
        }
        if raw_new_ids == 0 {
            return (collected, false);
        }

        let next_offset = offset.saturating_add(arr.len() as u32);
        if next_offset <= offset {
            return (collected, false);
        }
        match reported_total {
            Some(total) if next_offset as u64 >= total => return (collected, true),
            None if (arr.len() as u32) < HTTP_SESSIONS_PAGE_LIMIT => return (collected, true),
            _ => {}
        }
        offset = next_offset;
    }

    (collected, false)
}

fn is_healthy_storage_label(label: &str) -> bool {
    matches!(
        label.trim().to_ascii_lowercase().as_str(),
        "" | "ok" | "healthy" | "ready" | "readable" | "available" | "sqlite"
    )
}

fn is_storage_entry_healthy(entry: &Value) -> bool {
    match entry {
        Value::Null => true,
        Value::Bool(b) => *b,
        Value::String(s) => is_healthy_storage_label(s),
        Value::Object(map) => {
            if map.get("readable").and_then(Value::as_bool) == Some(false)
                || map.get("available").and_then(Value::as_bool) == Some(false)
                || map.get("ok").and_then(Value::as_bool) == Some(false)
                || map
                    .get("error")
                    .and_then(Value::as_str)
                    .is_some_and(|e| !e.trim().is_empty())
            {
                return false;
            }
            map.get("status").is_none_or(is_storage_entry_healthy)
        }
        _ => true,
    }
}

fn is_profile_storage_healthy(storage: Option<&Value>, profile: Option<&str>) -> bool {
    let Some(val) = storage else {
        return true;
    };
    let Value::Object(map) = val else {
        return is_storage_entry_healthy(val);
    };
    if map.is_empty() {
        return true;
    }
    if !is_storage_entry_healthy(val) {
        return false;
    }
    let clean_prof = profile.map(str::trim).filter(|s| !s.is_empty());
    let key = clean_prof.unwrap_or("default");
    if let Some(entry) = map.get(key) {
        return is_storage_entry_healthy(entry);
    }
    if clean_prof.is_none() {
        return map
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "status" | "readable" | "available" | "ok"))
            .all(|(_, v)| is_storage_entry_healthy(v));
    }
    true
}

fn is_authorized_human_row(raw: &Value, expected_profile: Option<&str>) -> bool {
    if raw.get("hidden").and_then(Value::as_bool) == Some(true)
        || raw.get("is_hidden").and_then(Value::as_bool) == Some(true)
        || raw.get("internal").and_then(Value::as_bool) == Some(true)
        || raw.get("unauthorized").and_then(Value::as_bool) == Some(true)
        || raw.get("authorized").and_then(Value::as_bool) == Some(false)
        || raw
            .get("visibility")
            .and_then(Value::as_str)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("hidden"))
    {
        return false;
    }
    if raw
        .get("source")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|src| {
            matches!(
                src.as_str(),
                "kanban" | "tool" | "oneshot" | "api_server" | "subagent"
            )
        })
    {
        return false;
    }
    if let Some(row_prof) = raw
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let expected = expected_profile
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        if row_prof != expected {
            return false;
        }
    }
    true
}
