//! Poll the open group and convert its events to timeline rows.
use crate::dto_views::{RoomTransportKind, UnifiedMessage};
use crate::engine::HomiesEngine;
use crate::error::CoreResult;
use homies_hermes::RoomEvent;
use serde_json::Value;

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
