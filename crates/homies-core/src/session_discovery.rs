//! Cross-surface 1:1 session discovery across `stored`/`live` scopes and profiles.

use std::collections::{HashMap, HashSet};

use homies_hermes::{
    GatewayConnection, GatewayHttpClient, HermesError, ProfileInfo, SessionListRow,
    CANONICAL_SESSION_LIST_MAX_LIMIT,
};

use crate::session_discovery_http::fetch_supplemental_http_sessions;

/// Standalone `session.list` accepts limits above canonical's 200 ceiling (no `scope`/`offset`).
const STANDALONE_STORED_LIST_LIMIT: u32 = 1_000;

/// Completeness of a cross-profile session discovery pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiscoveryCompleteness {
    Complete,
    Partial,
    AllFailed,
}

/// One discovered 1:1 session row paired with the profile it was queried under.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredSession {
    /// Merged `session.list` row keyed by its durable session id.
    pub row: SessionListRow,
    /// Gateway profile this session belongs to, when known.
    pub profile: Option<String>,
    /// Ephemeral runtime id the gateway used before the durable id existed, when it differs.
    pub runtime_session_id: Option<String>,
}

/// Return the canonical durable session id (`resolved_id` if non-empty, else `effective_id`).
pub fn durable_session_id(row: &SessionListRow) -> String {
    row.resolved_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| row.effective_id().trim())
        .to_string()
}

/// Return the gateway-provided session title (`title`, falling back to `root_title`), or empty.
pub fn resolve_session_title(row: &SessionListRow) -> String {
    let primary = row.title.trim();
    if !primary.is_empty() {
        return row.title.clone();
    }
    row.root_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_default()
}

/// Union `stored` and `live` session batches across profiles by durable session id.
pub fn merge_discovered_sessions(
    batches: Vec<(Option<String>, Vec<SessionListRow>, Vec<SessionListRow>)>,
) -> Vec<DiscoveredSession> {
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut ambiguous_profiles: HashSet<String> = HashSet::new();
    let mut out: Vec<DiscoveredSession> = Vec::new();

    for (profile, stored, live) in batches {
        for mut row in stored.into_iter().chain(live) {
            let sid = durable_session_id(&row);
            if sid.is_empty() {
                continue;
            }
            let raw_sid = row.effective_id().trim().to_string();
            // Keep the gateway's runtime `session_id` intact: the durable id is derived by
            // `durable_session_id`, and the ingestion pass needs the runtime id to promote a
            // staged `dm:<alias>:<runtime_id>` chat onto its durable key.
            if row.session_id.trim().is_empty() {
                row.session_id = sid.clone();
            }
            if let Some(&pos) = index_by_id.get(&sid) {
                let existing = &mut out[pos];
                existing.row.running |= row.running;
                if existing.row.title.trim().is_empty() && !row.title.trim().is_empty() {
                    existing.row.title = row.title;
                }
                if existing
                    .row
                    .root_title
                    .as_deref()
                    .is_none_or(|t| t.trim().is_empty())
                    && row
                        .root_title
                        .as_deref()
                        .is_some_and(|t| !t.trim().is_empty())
                {
                    existing.row.root_title = row.root_title;
                }
                if existing
                    .row
                    .preview
                    .as_deref()
                    .is_none_or(|p| p.trim().is_empty())
                    && row.preview.as_deref().is_some_and(|p| !p.trim().is_empty())
                {
                    existing.row.preview = row.preview;
                }
                if existing.row.model.is_none() {
                    existing.row.model = row.model;
                }
                if existing.row.source.is_none() {
                    existing.row.source = row.source;
                }
                existing.row.message_count = existing.row.message_count.max(row.message_count);
                existing.row.started_at = match (existing.row.started_at, row.started_at) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                match (&existing.profile, &profile) {
                    (None, Some(_)) if !ambiguous_profiles.contains(&sid) => {
                        existing.profile = profile.clone();
                    }
                    (Some(prev), Some(curr)) if prev != curr => {
                        ambiguous_profiles.insert(sid.clone());
                        existing.profile = None;
                        // The runtime id may belong to either conflicting profile;
                        // it must not be installed on a chat of unknown profile.
                        existing.runtime_session_id = None;
                    }
                    _ => {}
                }
                if !ambiguous_profiles.contains(&sid)
                    && existing.runtime_session_id.is_none()
                    && !raw_sid.is_empty()
                    && raw_sid != sid
                {
                    existing.runtime_session_id = Some(raw_sid.clone());
                }
            } else {
                let runtime = (!raw_sid.is_empty() && raw_sid != sid).then(|| raw_sid.clone());
                index_by_id.insert(sid, out.len());
                out.push(DiscoveredSession {
                    row,
                    profile: profile.clone(),
                    runtime_session_id: runtime,
                });
            }
        }
    }
    out
}

/// Fetch `session.list` / `session.active_list` across `stored` and `live` surfaces for each profile.
pub async fn discover_gateway_sessions(
    ws: &GatewayConnection,
    profiles: &[ProfileInfo],
    include_hidden: bool,
) -> Vec<DiscoveredSession> {
    discover_gateway_sessions_with_status(ws, None, profiles, include_hidden)
        .await
        .0
}

pub(crate) async fn discover_gateway_sessions_with_status(
    ws: &GatewayConnection,
    http: Option<&GatewayHttpClient>,
    profiles: &[ProfileInfo],
    include_hidden: bool,
) -> (Vec<DiscoveredSession>, DiscoveryCompleteness) {
    let mut seen = HashSet::new();
    let mut targets: Vec<Option<String>> = Vec::new();
    for p in profiles {
        let name = p.name.trim();
        if !name.is_empty() && seen.insert(name.to_string()) {
            targets.push(Some(name.to_string()));
        }
    }
    if targets.is_empty() {
        targets.push(None);
    }

    let mut batches = Vec::new();
    let mut succeeded = 0usize;
    let mut failed = 0usize;

    for profile in targets {
        let prof_ref = profile.as_deref();
        match ws
            .sessions_list(
                "stored",
                STANDALONE_STORED_LIST_LIMIT,
                include_hidden,
                prof_ref,
            )
            .await
        {
            Ok(stored) => {
                succeeded += 1;
                let saturated = ws.is_session_authority()
                    && stored.len() >= CANONICAL_SESSION_LIST_MAX_LIMIT as usize;
                batches.push((profile.clone(), stored, Vec::new()));
                if let Some(http_client) = http.filter(|_| saturated) {
                    let (extra, complete) =
                        fetch_supplemental_http_sessions(http_client, prof_ref).await;
                    if !extra.is_empty() {
                        batches.push((profile.clone(), extra, Vec::new()));
                    }
                    if !complete {
                        failed += 1;
                    }
                }
            }
            Err(_) => {
                failed += 1;
            }
        }

        if ws.is_session_authority() {
            match ws
                .sessions_list(
                    "live",
                    CANONICAL_SESSION_LIST_MAX_LIMIT,
                    include_hidden,
                    prof_ref,
                )
                .await
            {
                Ok(live) => {
                    succeeded += 1;
                    batches.push((profile.clone(), Vec::new(), live));
                }
                Err(_) => {
                    failed += 1;
                }
            }
        } else {
            match ws.sessions_active_list(prof_ref).await {
                Ok(active_rows) => {
                    succeeded += 1;
                    for active in active_rows {
                        let eff_profile = profile.clone().or_else(|| {
                            active
                                .profile
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                        });
                        batches.push((
                            eff_profile,
                            Vec::new(),
                            vec![active.into_session_list_row()],
                        ));
                    }
                }
                Err(err) if is_method_not_found(&err) => {}
                Err(_) => {
                    failed += 1;
                }
            }
        }
    }

    let completeness = if succeeded == 0 && failed > 0 {
        DiscoveryCompleteness::AllFailed
    } else if failed > 0 {
        DiscoveryCompleteness::Partial
    } else {
        DiscoveryCompleteness::Complete
    };
    (merge_discovered_sessions(batches), completeness)
}

fn is_method_not_found(err: &HermesError) -> bool {
    matches!(err, HermesError::RpcError { code, message } if *code == -32601 || {
        let lower = message.to_ascii_lowercase();
        lower.contains("method not found") || lower.contains("unknown method")
    })
}

#[cfg(test)]
#[path = "session_discovery_test.rs"]
mod tests;
