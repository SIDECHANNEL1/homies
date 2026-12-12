//! Parallel fleet synchronization for `HomiesEngine`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use homies_hermes::{GroupsStateResult, Room, SessionListRow};

use crate::engine::HomiesEngine;
use crate::engine_room_sync::{fetch_hosted_rooms_paged, HostedRoomsFetch};
use crate::error::CoreResult;
use crate::instance_identity::same_backend;
use crate::session_discovery::{
    discover_gateway_sessions_with_status, durable_session_id, DiscoveredSession,
    DiscoveryCompleteness,
};
use crate::state::session_visibility::partition_discovered_ids;
use crate::state::HostedRoomOwner;

impl HomiesEngine {
    /// Persist a live identity so the endpoint's alias keeps merging after a restart, even when
    /// this endpoint is the one that is offline.
    pub(crate) async fn remember_gateway_identity(&self, gateway_id: &str) {
        let instance_id = {
            let st = self.state.read().await;
            st.gateways
                .get(gateway_id)
                .and_then(|gw| gw.instance_id.clone())
        };
        if let Some(instance_id) = instance_id {
            let store = self.store.lock().expect("store lock");
            if let Err(error) = store.save_gateway_identity(gateway_id, &instance_id) {
                tracing::warn!(gateway = gateway_id, %error, "failed to persist gateway identity");
            }
        }
    }

    /// Refresh all connected gateways concurrently with full per-gateway fault isolation.
    pub async fn refresh_all_gateways(self: &Arc<Self>) -> CoreResult<()> {
        let ids: Vec<String> = {
            let conns = self.connections.lock().await;
            conns.keys().cloned().collect()
        };
        let mut tasks = Vec::new();
        for id in ids {
            let eng = Arc::clone(self);
            tasks.push(tokio::spawn(async move {
                let _ = eng.sync_one_gateway(&id).await;
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        let _ = self.sync_open_group_if_needed().await;
        self.emit_state().await;
        Ok(())
    }

    /// Synchronize profiles, 1:1 sessions, hosted rooms, Conduit links/drafts/copies/invites,
    /// and waiting items for a single connected gateway without destructively replacing known
    /// history or state on partial failures.
    pub async fn sync_one_gateway(&self, gateway_id: &str) -> CoreResult<()> {
        let (http, ws, sync_lock) = {
            let guard = self.connections.lock().await;
            let Some(conn) = guard.get(gateway_id) else {
                return Ok(());
            };
            (
                conn.http.clone(),
                conn.ws.clone(),
                Arc::clone(&conn.sync_lock),
            )
        };

        // Publish this gateway's refreshes in order, including edits racing the fleet poll.
        let _sync = sync_lock.lock().await;
        let (include_hidden, prev_profiles, prev_avatars, identity_known) = {
            let st = self.state.read().await;
            let gw = st.gateways.get(gateway_id);
            (
                st.include_hidden_sessions,
                gw.map(|g| g.profiles.clone()).unwrap_or_default(),
                gw.map(|g| g.profile_avatars.clone()).unwrap_or_default(),
                gw.is_some_and(|g| g.instance_id.is_some()),
            )
        };

        let profiles_res = ws.profiles_list().await;
        let active_profiles = profiles_res.as_ref().unwrap_or(&prev_profiles);
        let mut profile_avatars = BTreeMap::new();
        if profiles_res.is_ok() {
            for profile in active_profiles.iter().filter(|p| p.has_avatar) {
                if let Ok(asset) = ws.profiles_get_asset(&profile.name, "avatar").await {
                    if let Some(data) = asset["data"]
                        .as_str()
                        .filter(|url| url.starts_with("data:"))
                    {
                        profile_avatars.insert(profile.name.clone(), data.to_owned());
                        continue;
                    }
                }
                if let Some(cached) = prev_avatars.get(&profile.name) {
                    profile_avatars.insert(profile.name.clone(), cached.clone());
                }
            }
        }

        let model_opts = ws.model_options(None, false).await.ok();
        let (mut discovered, mut discovery_status) = discover_gateway_sessions_with_status(
            &ws,
            Some(&http),
            active_profiles,
            include_hidden,
        )
        .await;
        if profiles_res.is_err()
            && prev_profiles.is_empty()
            && discovery_status == DiscoveryCompleteness::Complete
        {
            discovery_status = DiscoveryCompleteness::Partial;
        }
        let sessions: Vec<SessionListRow> = discovered.iter().map(|d| d.row.clone()).collect();
        let (idle_sids, _session_ids) = partition_discovered_ids(&discovered);
        let subagents = ws.subagent_list().await.ok();

        let mut hosted_fetch = fetch_hosted_rooms_paged(&ws, active_profiles).await;
        if let HostedRoomsFetch::Fetched {
            complete, owners, ..
        } = &mut hosted_fetch
        {
            *complete &= profiles_res.is_ok();
            // A partial catalog cannot disambiguate a room before the state RPC.
            if !*complete {
                let st = self.state.read().await;
                if let Some(gw) = st.gateways.get(gateway_id) {
                    for (id, owner) in owners {
                        // A previously stored owner that differs, or no stored owner
                        // at all, is unverified on an incomplete catalog.
                        let unverified = match gw.hosted_room_owners.get(id) {
                            Some(old) => old != owner,
                            None => true,
                        };
                        if unverified {
                            *owner = HostedRoomOwner::Ambiguous;
                        }
                    }
                }
            }
        }
        let mut fetched_room_states: HashMap<String, GroupsStateResult> = HashMap::new();
        if let HostedRoomsFetch::Fetched {
            ref rooms,
            ref owners,
            ..
        } = hosted_fetch
        {
            for room in rooms {
                let Some(HostedRoomOwner::Profile(prof)) = owners.get(&room.room_id) else {
                    continue;
                };
                if let Ok(st) = ws.groups_state(&room.room_id, false, prof.as_deref()).await {
                    fetched_room_states.insert(room.room_id.clone(), st);
                }
            }
        }

        // Conduit plugin HTTP calls (gracefully tolerate missing plugin and partial errors).
        let caps_ok = http.get_capabilities().await.is_ok();
        let (
            setup_ready,
            identity_words,
            links,
            drafts,
            copies,
            invites,
            room_approvals,
            waiting_raw,
        ) = if caps_ok {
            (
                http.get_rooms_setup(None).await.ok().map(|s| s.ready),
                http.get_rooms_identity().await.ok().and_then(|i| i.words),
                http.get_rooms_links().await.ok().map(|r| r.links),
                http.get_rooms_drafts().await.ok(),
                http.get_rooms_copies().await.ok(),
                http.get_rooms_invites().await.ok(),
                http.get_rooms_approvals().await.ok(),
                http.get_waiting(None).await.ok(),
            )
        } else {
            Default::default()
        };

        let mut copy_authorities = HashMap::new();
        if let Some(ref copy_list) = copies {
            for copy in copy_list {
                if let Ok(log) = http.get_room_copy_log(&copy.room_id, 0, 1).await {
                    if !log.authority.gateway_id.is_empty() {
                        copy_authorities.insert(copy.room_id.clone(), log.authority.gateway_id);
                    }
                }
            }
        }

        if caps_ok && !discovered.is_empty() {
            populate_profile_scoped_previews(&http, active_profiles.len() > 1, &mut discovered)
                .await;
        }

        let described = if !identity_known && ws.is_session_authority() {
            ws.runtime_describe().await.ok()
        } else {
            None
        };

        let fleet = self.fleet.lock().expect("fleet lock").clone();
        let (migrations, idle_with_admission) = {
            let mut st = self.state.write().await;
            let gw_entry = st.gateways.entry(gateway_id.to_string()).or_default();
            gw_entry.endpoint_id = gateway_id.to_string();
            gw_entry.connected = ws.is_connected();
            gw_entry.connecting = false;
            gw_entry.session_authority = ws.is_session_authority();
            if let Some(desc) = &described {
                gw_entry.apply_runtime_description(desc);
            }
            if caps_ok {
                gw_entry.conduit_plugin_available = true;
            }
            if let Some(ready) = setup_ready {
                gw_entry.rooms_setup_ready = ready;
            }
            if let Some(words) = identity_words {
                gw_entry.identity_words = words;
            }
            if let Ok(fetched_profiles) = profiles_res {
                gw_entry.profiles = fetched_profiles;
                gw_entry.profile_avatars = profile_avatars;
            }
            if let Some(opts) = model_opts {
                gw_entry.model_providers = opts.providers;
                gw_entry.current_model = opts.model;
                gw_entry.current_provider = opts.provider;
            }
            apply_hosted_rooms_fetch(gw_entry, hosted_fetch, fetched_room_states);
            if let Some(l) = links {
                gw_entry.links = l;
            }
            if let Some(d) = drafts {
                gw_entry.drafts = d;
            }
            if let Some(c) = copies {
                gw_entry.copies = c;
            }
            gw_entry.copy_authorities.extend(copy_authorities);
            if let Some(inv) = invites {
                gw_entry.invites = inv;
            }
            if let Some(app) = room_approvals {
                gw_entry.room_approvals = app;
            }
            if waiting_raw.is_some() {
                gw_entry.waiting_raw = waiting_raw;
            }
            if let Some(subs) = subagents {
                gw_entry.subagents = subs;
            }

            let migrations = st.ingest_discovered_sessions_with_mode(
                gateway_id,
                discovered,
                None,
                include_hidden,
            );
            let visible_rows: Vec<SessionListRow> = sessions
                .into_iter()
                .filter(|row| st.is_session_row_visible(gateway_id, row))
                .collect();
            let late_wide_guard = include_hidden && !st.include_hidden_sessions;
            if let Some(gw_entry) = st.gateways.get_mut(gateway_id) {
                if !(late_wide_guard && !gw_entry.sessions.is_empty()) {
                    match discovery_status {
                        DiscoveryCompleteness::Complete => gw_entry.sessions = visible_rows,
                        DiscoveryCompleteness::Partial => {
                            merge_session_rows(&mut gw_entry.sessions, visible_rows)
                        }
                        DiscoveryCompleteness::AllFailed => {}
                    }
                }
            }
            st.recompute_unified_rooms(&fleet);
            let reconcile_cids: Vec<String> = st
                .direct_chats
                .values()
                .filter(|chat| {
                    same_backend(&st.gateways, &chat.gateway_id, gateway_id)
                        && chat.active_admission_id.is_some()
                        && idle_sids.contains(&chat.session_id)
                })
                .map(|chat| chat.conversation_id.clone())
                .collect();
            (migrations, reconcile_cids)
        };
        self.persist_key_migrations(&migrations).await?;
        for cid in idle_with_admission {
            let _ = self.reconcile_chat_with_ws(&cid, &ws).await;
        }
        if described.is_some() {
            self.remember_gateway_identity(gateway_id).await;
        }

        Ok(())
    }
}

fn merge_session_rows(existing: &mut Vec<SessionListRow>, fresh: Vec<SessionListRow>) {
    let fresh_ids: HashSet<String> = fresh.iter().map(durable_session_id).collect();
    let mut merged = fresh;
    for prev in existing.drain(..) {
        let id = durable_session_id(&prev);
        if !id.is_empty() && !fresh_ids.contains(&id) {
            merged.push(prev);
        }
    }
    *existing = merged;
}

async fn populate_profile_scoped_previews(
    http: &homies_hermes::GatewayHttpClient,
    multi_profile: bool,
    discovered: &mut [DiscoveredSession],
) {
    let mut ids_by_profile: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
    let mut seen_by_profile: BTreeMap<Option<String>, HashSet<String>> = BTreeMap::new();
    for item in discovered.iter() {
        if multi_profile && item.profile.is_none() {
            continue;
        }
        let sid = durable_session_id(&item.row);
        let raw_sid = item
            .runtime_session_id
            .clone()
            .unwrap_or_else(|| item.row.effective_id().to_string());
        let seen = seen_by_profile.entry(item.profile.clone()).or_default();
        let list = ids_by_profile.entry(item.profile.clone()).or_default();
        for id in [sid, raw_sid] {
            if !id.is_empty() && seen.insert(id.clone()) {
                list.push(id);
            }
        }
    }

    let mut responses: BTreeMap<Option<String>, serde_json::Value> = BTreeMap::new();
    for (prof, ids) in ids_by_profile {
        if let Ok(val) = http
            .post_latest_preview_for_profile(&ids, prof.as_deref())
            .await
        {
            responses.insert(prof, val);
        }
    }

    for item in discovered.iter_mut() {
        let Some(resp) = responses.get(&item.profile) else {
            continue;
        };
        let sid = durable_session_id(&item.row);
        let raw_sid = item
            .runtime_session_id
            .as_deref()
            .unwrap_or_else(|| item.row.effective_id());
        let map = resp
            .get("sessions")
            .and_then(serde_json::Value::as_object)
            .or_else(|| resp.get("previews").and_then(serde_json::Value::as_object))
            .or_else(|| resp.as_object());
        let entry = map.and_then(|m| {
            m.get(&sid)
                .or_else(|| (!raw_sid.is_empty()).then(|| m.get(raw_sid)).flatten())
        });
        let text = entry
            .and_then(|v| {
                v.get("text")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| v.as_str())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(preview_text) = text {
            item.row.preview = Some(preview_text);
        }
    }
}

fn apply_hosted_rooms_fetch(
    gw_entry: &mut crate::state::GatewayRuntimeState,
    fetch: HostedRoomsFetch,
    mut fetched_states: HashMap<String, GroupsStateResult>,
) {
    match fetch {
        HostedRoomsFetch::Fetched {
            complete,
            driver,
            authority_gateway_id,
            seatable_profiles,
            mut rooms,
            mut owners,
        } => {
            gw_entry.rooms_supported = driver;
            if authority_gateway_id.is_some() {
                gw_entry.authority_gateway_id = authority_gateway_id;
            }
            gw_entry.seatable_profiles = seatable_profiles;
            if complete {
                for room in &rooms {
                    if let Some(prev) = gw_entry.room_states.remove(&room.room_id) {
                        fetched_states.entry(room.room_id.clone()).or_insert(prev);
                    }
                }
                gw_entry.hosted_rooms = rooms;
                gw_entry.hosted_room_owners = owners;
                gw_entry.room_states = fetched_states;
            } else {
                let seen: HashSet<String> = rooms.iter().map(|r| r.room_id.clone()).collect();
                for prev in gw_entry.hosted_rooms.drain(..) {
                    if !seen.contains(&prev.room_id) {
                        if let Some(prev_owner) = gw_entry.hosted_room_owners.get(&prev.room_id) {
                            owners.insert(prev.room_id.clone(), prev_owner.clone());
                        }
                        rooms.push(prev);
                    } else if gw_entry
                        .hosted_room_owners
                        .get(&prev.room_id)
                        .zip(owners.get(&prev.room_id))
                        .is_some_and(|(a, b)| a != b)
                    {
                        owners.insert(prev.room_id.clone(), HostedRoomOwner::Ambiguous);
                    }
                }
                gw_entry.hosted_rooms = rooms;
                gw_entry.hosted_room_owners = owners;
                gw_entry.room_states.extend(fetched_states);
            }
        }
        HostedRoomsFetch::Unsupported => {
            gw_entry.rooms_supported = false;
            gw_entry.hosted_rooms = Vec::<Room>::new();
            gw_entry.hosted_room_owners.clear();
            gw_entry.room_states.clear();
        }
        HostedRoomsFetch::Failed => {}
    }
}
