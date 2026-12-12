//! Parallel fleet synchronization and active-room polling for `HomiesEngine`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use homies_hermes::{GroupsStateResult, RoomEvent};
use serde_json::Value;

use crate::dto_views::{RoomTransportKind, UnifiedMessage};
use crate::engine::HomiesEngine;
use crate::error::CoreResult;
use crate::session_discovery::discover_gateway_sessions;
use crate::state::session_visibility::partition_discovered_ids;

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
    /// and waiting items for a single connected gateway.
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
        let include_hidden = self.state.read().await.include_hidden_sessions;
        let profiles = ws.profiles_list().await.unwrap_or_default();
        let mut profile_avatars = BTreeMap::new();
        for profile in profiles.iter().filter(|p| p.has_avatar) {
            if let Ok(asset) = ws.profiles_get_asset(&profile.name, "avatar").await {
                if let Some(data) = asset["data"]
                    .as_str()
                    .filter(|url| url.starts_with("data:"))
                {
                    profile_avatars.insert(profile.name.clone(), data.to_owned());
                }
            }
        }
        let model_opts = ws.model_options(None, false).await.ok();
        let discovered = discover_gateway_sessions(&ws, &profiles, include_hidden).await;
        let (idle_sids, session_ids) = partition_discovered_ids(&discovered);
        let subagents = ws.subagent_list().await.unwrap_or_default();

        let (rooms_supported, authority_gateway_id, seatable_profiles, hosted_rooms) =
            match ws.groups_capabilities(None).await {
                Ok(caps) => {
                    let rooms = ws
                        .groups_list(false, Some(200), Some(0), None)
                        .await
                        .map(|r| r.rooms)
                        .unwrap_or_default();
                    (
                        caps.driver,
                        Some(caps.authority_gateway_id),
                        caps.seatable_profiles.unwrap_or_default(),
                        rooms,
                    )
                }
                Err(_) => (false, None, Vec::new(), Vec::new()),
            };

        let mut room_states: HashMap<String, GroupsStateResult> = HashMap::new();
        for room in &hosted_rooms {
            if let Ok(st) = ws.groups_state(&room.room_id, false, None).await {
                room_states.insert(room.room_id.clone(), st);
            }
        }

        // Conduit plugin HTTP calls (gracefully tolerate missing plugin).
        let caps_ok = http.get_capabilities().await.is_ok();
        let setup_ready = if caps_ok {
            http.get_rooms_setup(None)
                .await
                .map(|s| s.ready)
                .unwrap_or(false)
        } else {
            false
        };
        let identity_words = if caps_ok {
            http.get_rooms_identity()
                .await
                .ok()
                .and_then(|i| i.words)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let links = if caps_ok {
            http.get_rooms_links()
                .await
                .map(|r| r.links)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let drafts = if caps_ok {
            http.get_rooms_drafts().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let copies = if caps_ok {
            http.get_rooms_copies().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let invites = if caps_ok {
            http.get_rooms_invites().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let room_approvals = if caps_ok {
            http.get_rooms_approvals().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let waiting_raw = if caps_ok {
            http.get_waiting(None).await.ok()
        } else {
            None
        };

        let mut copy_authorities = HashMap::new();
        for copy in &copies {
            if let Ok(log) = http.get_room_copy_log(&copy.room_id, 0, 1).await {
                if !log.authority.gateway_id.is_empty() {
                    copy_authorities.insert(copy.room_id.clone(), log.authority.gateway_id);
                }
            }
        }

        let previews_map = if caps_ok && !session_ids.is_empty() {
            http.post_latest_preview(&session_ids).await.ok()
        } else {
            None
        };

        // A gateway whose identity is still unknown is asked again; older gateways keep failing.
        let identity_known = {
            let st = self.state.read().await;
            st.gateways
                .get(gateway_id)
                .is_some_and(|gw| gw.instance_id.is_some())
        };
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
            if authority_gateway_id.is_some() {
                gw_entry.authority_gateway_id = authority_gateway_id;
            }
            gw_entry.conduit_plugin_available = caps_ok;
            gw_entry.rooms_supported = rooms_supported;
            gw_entry.rooms_setup_ready = setup_ready;
            gw_entry.identity_words = identity_words;
            gw_entry.profiles = profiles;
            gw_entry.profile_avatars = profile_avatars;
            if let Some(opts) = model_opts {
                gw_entry.model_providers = opts.providers;
                gw_entry.current_model = opts.model;
                gw_entry.current_provider = opts.provider;
            }
            gw_entry.seatable_profiles = seatable_profiles;
            gw_entry.links = links;
            gw_entry.hosted_rooms = hosted_rooms;
            gw_entry.room_states = room_states;
            gw_entry.drafts = drafts;
            gw_entry.copies = copies;
            gw_entry.copy_authorities.extend(copy_authorities);
            gw_entry.invites = invites;
            gw_entry.room_approvals = room_approvals;
            gw_entry.waiting_raw = waiting_raw;
            gw_entry.subagents = subagents;

            let migrations = st.apply_gateway_discovery(
                gateway_id,
                discovered,
                previews_map.as_ref(),
                include_hidden,
            );
            st.recompute_unified_rooms(&fleet);
            let reconcile_cids = st.idle_admission_conversations(gateway_id, &idle_sids);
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

    /// Poll active open group room (every ~2s) via Host `groups.log`/`groups.state`
    /// or Member `/rooms/copies/log`.
    pub async fn sync_open_group_if_needed(&self) -> CoreResult<()> {
        let open_id = self.state.read().await.open_conversation_id.clone();
        let Some(cid) = open_id else {
            return Ok(());
        };
        if !cid.starts_with("room:") {
            return Ok(());
        }
        self.sync_room_messages(&cid).await
    }

    pub(crate) async fn sync_room_messages(&self, conv_id: &str) -> CoreResult<()> {
        let room_meta = {
            let st = self.state.read().await;
            let room_id = conv_id.strip_prefix("room:").unwrap_or(conv_id);
            st.rooms.iter().find(|r| r.room_id == room_id).cloned()
        };
        let Some(room) = room_meta else {
            return Ok(());
        };
        let since_seq = self
            .state
            .read()
            .await
            .room_cursors
            .get(conv_id)
            .copied()
            .unwrap_or(0);

        let (events, latest_seq, driver_state) = match room.transport {
            RoomTransportKind::HostRpc => {
                let ws = self.clone_ws(&room.primary_gateway_id).await?;
                let st_res = ws.groups_state(&room.room_id, false, None).await.ok();
                let log_res = ws
                    .groups_log(&room.room_id, since_seq, Some(200), false, None)
                    .await?;
                (log_res.events, log_res.latest_seq, st_res)
            }
            RoomTransportKind::MemberCopy => {
                let http = self.clone_http(&room.primary_gateway_id).await?;
                let log_res = http
                    .get_room_copy_log(&room.room_id, since_seq, 200)
                    .await?;
                (log_res.events, log_res.latest_seq, None)
            }
            RoomTransportKind::DraftOnly | RoomTransportKind::InvitePending => {
                return Ok(());
            }
        };

        let mut changed = false;
        {
            let mut st = self.state.write().await;
            if let Some(ds) = driver_state {
                if let Some(gw) = st.gateways.get_mut(&room.primary_gateway_id) {
                    gw.room_states.insert(room.room_id.clone(), ds);
                }
                let fleet = self.fleet.lock().expect("fleet lock").clone();
                st.recompute_unified_rooms(&fleet);
                changed = true;
            }
            if !events.is_empty() {
                let list = st.room_messages.entry(conv_id.to_string()).or_default();
                for ev in &events {
                    if let Some(msg) = room_event_to_message(conv_id, ev, &room) {
                        if !list.iter().any(|existing| existing.id == msg.id) {
                            list.push(msg);
                            changed = true;
                        }
                    }
                }
                list.sort_by_key(|m| m.seq);
                st.room_cursors.insert(conv_id.to_string(), latest_seq);
            }
        }
        if changed {
            self.emit_state().await;
        }
        Ok(())
    }
}

pub(crate) fn room_event_to_message(
    conv_id: &str,
    ev: &RoomEvent,
    room: &crate::room_aggregator::UnifiedRoomState,
) -> Option<UnifiedMessage> {
    let text = ev
        .payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let (role, sender_name, sender_handle, sender_gw, is_outgoing) = match ev.kind.as_str() {
        "message.user" => {
            let post_by = ev
                .post
                .as_ref()
                .and_then(|p| p.get("by"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let name = post_by
                .or_else(|| ev.actor.display_name.clone())
                .unwrap_or_else(|| "You".to_string());
            ("user".to_string(), name, None, None, true)
        }
        "message.member" => {
            let member = room.members.iter().find(|m| m.member_id == ev.actor.id);
            let handle = member
                .map(|m| m.handle.clone())
                .or_else(|| ev.actor.profile.clone())
                .unwrap_or_else(|| ev.actor.id.clone());
            let name = member
                .map(|m| m.display_name.clone())
                .or_else(|| ev.actor.display_name.clone())
                .unwrap_or_else(|| handle.clone());
            let gw = member.and_then(|m| m.gateway_label.clone());
            ("assistant".to_string(), name, Some(handle), gw, false)
        }
        "room.created"
        | "room.renamed"
        | "room.members_changed"
        | "room.stop_requested"
        | "room.disbanded" => {
            let sys_text = if text.is_empty() {
                ev.kind.replace('.', " ")
            } else {
                text.clone()
            };
            return Some(UnifiedMessage {
                id: format!("room-ev:{}:{}", ev.room_id, ev.event_id),
                conversation_id: conv_id.to_string(),
                seq: ev.seq,
                role: "system".to_string(),
                sender_name: "Room".to_string(),
                sender_handle: None,
                sender_gateway_label: None,
                is_outgoing: false,
                text: sys_text,
                reasoning: None,
                tool_events: Vec::new(),
                timestamp: ev.created_at as i64,
                thread_id: None,
                delivery_status: None,
                event_kind: ev.kind.clone(),
                ..UnifiedMessage::default()
            });
        }
        _ => return None,
    };

    if text.is_empty() {
        return None;
    }

    Some(UnifiedMessage {
        id: format!("room-ev:{}:{}", ev.room_id, ev.event_id),
        conversation_id: conv_id.to_string(),
        seq: ev.seq,
        role,
        sender_name,
        sender_handle,
        sender_gateway_label: sender_gw,
        is_outgoing,
        text,
        reasoning: None,
        tool_events: Vec::new(),
        timestamp: ev.created_at as i64,
        thread_id: ev
            .payload
            .get("thread_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        delivery_status: Some("delivered".to_string()),
        event_kind: ev.kind.clone(),
        ..UnifiedMessage::default()
    })
}
