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

use crate::state::session_visibility::profiles_compatible;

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
///
/// Never accepts a row whose primary identity (`session_id` and `id`) is missing or blank.
pub fn durable_session_id(row: &SessionListRow) -> String {
    let primary = row.effective_id();
    if primary.is_empty() {
        return String::new();
    }
    row.resolved_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(primary)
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

fn max_opt_f64(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    }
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
            let mut sid = durable_session_id(&row);
            if sid.is_empty() {
                continue;
            }
            let raw_sid = row.effective_id().to_string();
            let row_profile = profile.clone().or_else(|| row.profile.clone());
            if row.resolved_id.is_none()
                && !row.id.trim().is_empty()
                && row.id.trim() != sid
                && index_by_id.get(row.id.trim()).is_some_and(|&idx| {
                    profiles_compatible(out[idx].profile.as_deref(), row_profile.as_deref())
                })
            {
                sid = row.id.trim().to_string();
            }
            // Keep the gateway's runtime `session_id` intact: the durable id is derived by
            // `durable_session_id`, and the ingestion pass needs the runtime id to promote a
            // staged `dm:<alias>:<runtime_id>` chat onto its durable key.
            if row.session_id.trim().is_empty() {
                row.session_id = sid.clone();
            }
            let direct_match = index_by_id.get(&sid).copied().filter(|&idx| {
                profiles_compatible(out[idx].profile.as_deref(), row_profile.as_deref())
            });
            let ancestor_match = row
                .lineage_ids
                .iter()
                .map(|a| a.trim())
                .filter(|a| !a.is_empty() && *a != sid)
                .find_map(|a| {
                    index_by_id.get(a).copied().filter(|&idx| {
                        profiles_compatible(out[idx].profile.as_deref(), row_profile.as_deref())
                    })
                });

            if let Some(pos) = direct_match.or(ancestor_match) {
                let is_tip_promoting_ancestor = direct_match.is_none();
                let existing = &mut out[pos];
                if is_tip_promoting_ancestor {
                    let prev_sid = durable_session_id(&existing.row);
                    if !prev_sid.is_empty() && !existing.row.lineage_ids.contains(&prev_sid) {
                        existing.row.lineage_ids.push(prev_sid);
                    }
                    existing.row.session_id = sid.clone();
                    if !row.id.trim().is_empty() {
                        existing.row.id = row.id.clone();
                    }
                    if !row.title.trim().is_empty() {
                        existing.row.title = row.title.clone();
                    }
                    if row.preview.as_deref().is_some_and(|p| !p.trim().is_empty()) {
                        existing.row.preview = row.preview.clone();
                    }
                }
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
                existing.row.live_message_count =
                    existing.row.live_message_count.max(row.live_message_count);
                existing.row.started_at = max_opt_f64(existing.row.started_at, row.started_at);
                existing.row.last_active = max_opt_f64(existing.row.last_active, row.last_active);
                existing.row.ended_at = max_opt_f64(existing.row.ended_at, row.ended_at);
                if existing.row.is_active.is_none() {
                    existing.row.is_active = row.is_active;
                }
                if existing.row.pinned.is_none() {
                    existing.row.pinned = row.pinned;
                }
                if existing.row.archived.is_none() {
                    existing.row.archived = row.archived;
                }
                if existing.row.unread.is_none() {
                    existing.row.unread = row.unread;
                }
                if existing.row.lineage_root_id.is_none() {
                    existing.row.lineage_root_id = row.lineage_root_id;
                }
                match (&existing.profile, &row_profile) {
                    (None, Some(_)) if !ambiguous_profiles.contains(&sid) => {
                        existing.profile = row_profile.clone();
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
                for anc in row.lineage_ids {
                    index_by_id.entry(anc.clone()).or_insert(pos);
                    if !existing.row.lineage_ids.contains(&anc) {
                        existing.row.lineage_ids.push(anc);
                    }
                }
                index_by_id.insert(sid, pos);
            } else {
                let runtime = (!raw_sid.is_empty() && raw_sid != sid).then_some(raw_sid);
                let pos = out.len();
                for anc in &row.lineage_ids {
                    let clean = anc.trim();
                    if !clean.is_empty() {
                        index_by_id.entry(clean.to_string()).or_insert(pos);
                    }
                }
                index_by_id.entry(sid).or_insert(pos);
                out.push(DiscoveredSession {
                    row,
                    profile: row_profile,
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
