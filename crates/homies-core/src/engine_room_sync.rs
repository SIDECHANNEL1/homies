//! Bounded, progress-safe hosted-room pagination (`groups.list`) and room log synchronization
//! (`groups.log` / `/rooms/copies/log`) without skipping unseen events on global `latest_seq`.

use std::collections::{HashMap, HashSet};

use homies_hermes::{
    GatewayConnection, GroupsStateResult, HermesError, ProfileInfo, Room, RoomEvent,
};
use serde_json::Value;

use crate::dto_views::{RoomTransportKind, UnifiedMessage};
use crate::engine::HomiesEngine;
use crate::error::{CoreError, CoreResult};
use crate::state::HostedRoomOwner;

const GROUPS_LIST_PAGE_LIMIT: u32 = 200;
const MAX_GROUPS_LIST_PAGES: usize = 50;
const ROOM_LOG_PAGE_LIMIT: u32 = 200;
const MAX_ROOM_LOG_PAGES: usize = 25;

pub(crate) enum HostedRoomsFetch {
    Fetched {
        complete: bool,
        driver: bool,
        authority_gateway_id: Option<String>,
        seatable_profiles: Vec<String>,
        rooms: Vec<Room>,
        owners: HashMap<String, HostedRoomOwner>,
    },
    Unsupported,
    Failed,
}

/// Page `groups.list` per available profile beyond 200 rooms with bounded, duplicate-safe
/// progress checks, retaining each room's owning profile and reporting `Partial` whenever one
/// profile fails, nonprogress occurs with a continuation, or the page cap is hit with a continuation.
pub(crate) async fn fetch_hosted_rooms_paged(
    ws: &GatewayConnection,
    profiles: &[ProfileInfo],
) -> HostedRoomsFetch {
    let mut seen_profiles = HashSet::new();
    let mut targets: Vec<Option<String>> = Vec::new();
    for p in profiles {
        let clean = p.name.trim();
        if !clean.is_empty() && seen_profiles.insert(clean.to_string()) {
            targets.push(Some(clean.to_string()));
        }
    }
    if targets.is_empty() {
        targets.push(None);
    }

    let first_prof = targets.first().and_then(|p| p.as_deref());
    let caps = match ws.groups_capabilities(None).await {
        Ok(c) => c,
        Err(err) if is_groups_unsupported(&err) => return HostedRoomsFetch::Unsupported,
        Err(_) => match first_prof {
            Some(p) => match ws.groups_capabilities(Some(p)).await {
                Ok(c) => c,
                Err(err) if is_groups_unsupported(&err) => return HostedRoomsFetch::Unsupported,
                Err(_) => return HostedRoomsFetch::Failed,
            },
            None => return HostedRoomsFetch::Failed,
        },
    };
    let driver = caps.driver;
    let authority_gateway_id =
        (!caps.authority_gateway_id.trim().is_empty()).then_some(caps.authority_gateway_id);
    let seatable_profiles = caps.seatable_profiles.unwrap_or_default();

    let mut rooms: Vec<Room> = Vec::new();
    let mut owners: HashMap<String, HostedRoomOwner> = HashMap::new();
    let mut any_succeeded = false;
    let mut any_incomplete = false;

    for target_profile in targets {
        let mut seen_in_profile = HashSet::new();
        let mut offset: u32 = 0;
        let mut pages = 0usize;

        loop {
            if pages >= MAX_GROUPS_LIST_PAGES {
                any_incomplete = true;
                break;
            }
            match ws
                .groups_list(
                    false,
                    Some(GROUPS_LIST_PAGE_LIMIT),
                    Some(offset),
                    target_profile.as_deref(),
                )
                .await
            {
                Ok(page) => {
                    any_succeeded = true;
                    pages += 1;
                    let page_empty = page.rooms.is_empty();
                    let mut added_in_profile = 0usize;
                    for room in page.rooms {
                        let rid = room.room_id.trim().to_string();
                        if rid.is_empty() || !seen_in_profile.insert(rid.clone()) {
                            continue;
                        }
                        added_in_profile += 1;
                        match owners.get(&rid) {
                            None => {
                                owners
                                    .insert(rid, HostedRoomOwner::Profile(target_profile.clone()));
                                rooms.push(room);
                            }
                            Some(HostedRoomOwner::Profile(prev)) if prev == &target_profile => {}
                            Some(_) => {
                                owners.insert(rid, HostedRoomOwner::Ambiguous);
                            }
                        }
                    }
                    let Some(next) = page.next_offset else {
                        break;
                    };
                    if page_empty
                        || added_in_profile == 0
                        || next <= offset as i64
                        || next > u32::MAX as i64
                    {
                        any_incomplete = true;
                        break;
                    }
                    offset = next as u32;
                }
                Err(_) => {
                    any_incomplete = true;
                    break;
                }
            }
        }
    }

    if !any_succeeded {
        return HostedRoomsFetch::Failed;
    }
    HostedRoomsFetch::Fetched {
        complete: !any_incomplete,
        driver,
        authority_gateway_id,
        seatable_profiles,
        rooms,
        owners,
    }
}

fn is_groups_unsupported(err: &HermesError) -> bool {
    matches!(err, HermesError::RpcError { code, message } if *code == -32601 || {
        let lower = message.to_ascii_lowercase();
        lower.contains("method not found") || lower.contains("unknown method")
    })
}

/// Compute the next per-room log cursor without jumping to a potentially global `latest_seq`.
pub(crate) fn advance_room_log_cursor(
    cur_since: i64,
    events: &[RoomEvent],
    log_cursor: i64,
    has_more: bool,
) -> i64 {
    match events.iter().map(|e| e.seq).max() {
        Some(max_seq) if has_more && log_cursor > max_seq => log_cursor,
        Some(max_seq) => max_seq.max(cur_since),
        None if has_more && log_cursor > cur_since => log_cursor,
        None => cur_since,
    }
}

impl HomiesEngine {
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
        // Room log sequences are per owning profile: when the owner changed since the
        // cached messages/cursor were accumulated, drop them instead of resuming the
        // previous owner's cursor against the new owner's log.
        if room.transport == RoomTransportKind::HostRpc {
            let route = self
                .hosted_room_profile(&room.primary_gateway_id, &room.room_id)
                .await?;
            let mut st = self.state.write().await;
            let stale = st
                .room_log_profiles
                .get(conv_id)
                .is_some_and(|prev| prev != &route);
            if stale {
                st.room_messages.remove(conv_id);
                st.room_cursors.remove(conv_id);
            }
            st.room_log_profiles.insert(conv_id.to_string(), route);
        }
        let initial_since = self
            .state
            .read()
            .await
            .room_cursors
            .get(conv_id)
            .copied()
            .unwrap_or(0);

        let mut cur_since = initial_since;
        let mut collected_events: Vec<RoomEvent> = Vec::new();
        let mut driver_state: Option<GroupsStateResult> = None;
        let mut pages_ok = 0usize;
        let mut first_err: Option<CoreError> = None;

        match room.transport {
            RoomTransportKind::HostRpc => {
                let profile = self
                    .hosted_room_profile(&room.primary_gateway_id, &room.room_id)
                    .await?;
                let ws = self.clone_ws(&room.primary_gateway_id).await?;
                driver_state = ws
                    .groups_state(&room.room_id, false, profile.as_deref())
                    .await
                    .ok();
                for _ in 0..MAX_ROOM_LOG_PAGES {
                    match ws
                        .groups_log(
                            &room.room_id,
                            cur_since,
                            Some(ROOM_LOG_PAGE_LIMIT),
                            false,
                            profile.as_deref(),
                        )
                        .await
                    {
                        Ok(log_res) => {
                            pages_ok += 1;
                            let next = advance_room_log_cursor(
                                cur_since,
                                &log_res.events,
                                log_res.cursor,
                                log_res.has_more,
                            );
                            let progressed = next > cur_since;
                            collected_events.extend(log_res.events);
                            cur_since = next;
                            if !log_res.has_more || !progressed {
                                break;
                            }
                        }
                        Err(err) => {
                            if pages_ok == 0 {
                                first_err = Some(CoreError::Hermes(err));
                            }
                            break;
                        }
                    }
                }
            }
            RoomTransportKind::MemberCopy => {
                let http = self.clone_http(&room.primary_gateway_id).await?;
                for _ in 0..MAX_ROOM_LOG_PAGES {
                    match http
                        .get_room_copy_log(&room.room_id, cur_since, ROOM_LOG_PAGE_LIMIT)
                        .await
                    {
                        Ok(log_res) => {
                            pages_ok += 1;
                            let next = advance_room_log_cursor(
                                cur_since,
                                &log_res.events,
                                log_res.cursor,
                                log_res.has_more,
                            );
                            let progressed = next > cur_since;
                            collected_events.extend(log_res.events);
                            cur_since = next;
                            if !log_res.has_more || !progressed {
                                break;
                            }
                        }
                        Err(err) => {
                            if pages_ok == 0 {
                                first_err = Some(CoreError::Hermes(err));
                            }
                            break;
                        }
                    }
                }
            }
            RoomTransportKind::DraftOnly | RoomTransportKind::InvitePending => {
                return Ok(());
            }
        }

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
            if !collected_events.is_empty() {
                let list = st.room_messages.entry(conv_id.to_string()).or_default();
                for ev in &collected_events {
                    if let Some(msg) = room_event_to_message(conv_id, ev, &room) {
                        if !list.iter().any(|existing| existing.id == msg.id) {
                            list.push(msg);
                            changed = true;
                        }
                    }
                }
                list.sort_by_key(|m| m.seq);
            }
            if cur_since > initial_since {
                st.room_cursors.insert(conv_id.to_string(), cur_since);
            }
        }
        if changed {
            self.emit_state().await;
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(())
    }
}

fn room_event_to_message(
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
                text
            };
            return Some(UnifiedMessage {
                id: format!("room-ev:{}:{}", ev.room_id, ev.event_id),
                conversation_id: conv_id.to_string(),
                seq: ev.seq,
                role: "system".to_string(),
                sender_name: "Room".to_string(),
                text: sys_text,
                timestamp: ev.created_at as i64,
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
