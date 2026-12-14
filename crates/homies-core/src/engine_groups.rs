//! Multiplayer group actions, link setup, and subagent inspection.

use std::collections::HashMap;

use homies_hermes::{DraftMemberInput, GatewayConnection, GatewayHttpClient};
use serde_json::Value;
use uuid::Uuid;

use crate::dto_commands::{CoreEvent, GroupMemberSpec};
use crate::dto_views::{GroupCreationProgress, RoomTransportKind};
use crate::engine::HomiesEngine;
use crate::engine_config::norm_opt;
use crate::engine_messaging::now_secs;
use crate::engine_messaging_intents::derive_group_event_id;
use crate::error::{CoreError, CoreResult};
use crate::group_orchestrator::{ensure_linked_pair, orchestrate_create_group};
use crate::room_aggregator::UnifiedRoomState;
use crate::store_intents::{
    classify_mutation_rpc_failure, OutboundIntent, OutboundIntentKind, OutboundIntentPayload,
    OutboundIntentStatus,
};

impl HomiesEngine {
    pub(crate) async fn create_group(
        &self,
        name: &str,
        host_gateway_id: &str,
        members: &[GroupMemberSpec],
        mark_own_fleet: bool,
    ) -> CoreResult<()> {
        let gw_map: HashMap<String, (GatewayHttpClient, GatewayConnection, String)> = {
            let conns = self.connections.lock().await;
            conns
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        (v.http.clone(), v.ws.clone(), v.display_name.clone()),
                    )
                })
                .collect()
        };

        let result = orchestrate_create_group(
            name,
            host_gateway_id,
            members,
            mark_own_fleet,
            &gw_map,
            |progress| {
                if let Ok(mut st) = self.state.try_write() {
                    st.group_creation = progress.clone();
                }
                self.emit(CoreEvent::GroupCreationUpdated { progress });
            },
        )
        .await;

        match result {
            Ok(room_id) => {
                let _ = self.sync_one_gateway(host_gateway_id).await;
                for m in members {
                    if m.gateway_id != host_gateway_id {
                        let _ = self.sync_one_gateway(&m.gateway_id).await;
                    }
                }
                let conv_id = format!("room:{room_id}");
                self.state.write().await.open_conversation_id = Some(conv_id.clone());
                let _ = self.sync_room_messages(&conv_id).await;
                Ok(())
            }
            Err(err) => {
                let fail_progress = GroupCreationProgress {
                    in_progress: false,
                    step: "Failed".to_string(),
                    detail: None,
                    error: Some(err.to_string()),
                    created_room_id: None,
                };
                self.state.write().await.group_creation = fail_progress.clone();
                self.emit(CoreEvent::GroupCreationUpdated {
                    progress: fail_progress,
                });
                Err(err)
            }
        }
    }

    pub(crate) async fn rename_group(&self, room_id: &str, name: &str) -> CoreResult<()> {
        let room = self.find_room(room_id).await?;
        let profile = self
            .hosted_room_profile(&room.primary_gateway_id, room_id)
            .await?;
        let ws = self.clone_ws(&room.primary_gateway_id).await?;
        let eid = format!("rn-{}", Uuid::new_v4());
        let _ = ws
            .groups_rename(room_id, &eid, name, profile.as_deref())
            .await?;
        self.sync_one_gateway(&room.primary_gateway_id).await
    }

    pub(crate) async fn disband_group(&self, room_id: &str) -> CoreResult<()> {
        let room = self.find_room(room_id).await?;
        let profile = self
            .hosted_room_profile(&room.primary_gateway_id, room_id)
            .await?;
        let ws = self.clone_ws(&room.primary_gateway_id).await?;
        let _ = ws.groups_disband(room_id, None, profile.as_deref()).await?;
        self.sync_one_gateway(&room.primary_gateway_id).await
    }

    pub(crate) async fn leave_group(
        &self,
        gateway_id: &str,
        link_id: &str,
        room_id: &str,
    ) -> CoreResult<()> {
        let http = self.clone_http(gateway_id).await?;
        let _ = http.leave_room(link_id, room_id, None).await?;
        let _ = http.delete_room_copy(room_id).await;
        self.sync_one_gateway(gateway_id).await
    }

    pub(crate) async fn accept_group_invite(
        &self,
        gateway_id: &str,
        link_id: &str,
        room_id: &str,
        profiles: &[GroupMemberSpec],
    ) -> CoreResult<()> {
        let http = self.clone_http(gateway_id).await?;
        let agents: Vec<DraftMemberInput> = profiles
            .iter()
            .map(|p| DraftMemberInput {
                profile: p.profile.clone(),
                handle: p.handle.clone(),
                display_name: p.display_name.clone(),
                choices: None,
            })
            .collect();
        let just_me = agents.is_empty();
        let _ = http
            .answer_room_invite(link_id, room_id, &agents, just_me)
            .await?;
        self.sync_one_gateway(gateway_id).await
    }

    pub(crate) async fn decline_group_invite(
        &self,
        gateway_id: &str,
        link_id: &str,
        room_id: &str,
    ) -> CoreResult<()> {
        let http = self.clone_http(gateway_id).await?;
        let _ = http
            .answer_room_invite(link_id, room_id, &[], false)
            .await?;
        self.sync_one_gateway(gateway_id).await
    }

    pub(crate) async fn update_room_member_choices(
        &self,
        gateway_id: &str,
        room_id: &str,
        profile: Option<&str>,
        choices: Value,
    ) -> CoreResult<()> {
        let http = self.clone_http(gateway_id).await?;
        let _ = http.put_room_choices(room_id, profile, choices).await?;
        self.sync_one_gateway(gateway_id).await
    }

    pub(crate) async fn remove_group_member(&self, room_id: &str, member: &str) -> CoreResult<()> {
        let room = self.find_room(room_id).await?;
        let gw_id = room.host_gateway_id.unwrap_or(room.primary_gateway_id);
        let http = self.clone_http(&gw_id).await?;
        let _ = http.remove_draft_member(room_id, member).await?;
        self.sync_one_gateway(&gw_id).await
    }

    pub(crate) async fn send_group_message(
        &self,
        conversation_id: &str,
        clean: &str,
        thread_id: Option<&str>,
        intent_id: &str,
    ) -> CoreResult<()> {
        let existing = self.load_intent_record(intent_id).await?;
        let room = {
            let st = self.state.read().await;
            let rid = conversation_id
                .strip_prefix("room:")
                .unwrap_or(conversation_id);
            st.rooms
                .iter()
                .find(|r| r.room_id == rid)
                .cloned()
                .ok_or_else(|| CoreError::NotFound(format!("group '{rid}' not found")))?
        };
        if let Some(ref record) = existing {
            if record.kind != OutboundIntentKind::GroupSend
                || record.conversation_id != conversation_id
                || record.payload.text != clean
            {
                return Err(CoreError::InvalidCommand(
                    "intent_id is already bound to a different group target or message".into(),
                ));
            }
            if !record.payload.status.is_open() {
                return Ok(());
            }
            let can_retry_pre = record.payload.status == OutboundIntentStatus::FailedPreAdmission
                && record.payload.failure_retryable == Some(true);
            if !can_retry_pre {
                if record.payload.status == OutboundIntentStatus::Submitting
                    && record.payload.failure_retryable.is_none()
                    && room.transport == RoomTransportKind::HostRpc
                {
                    // Verify on the route the failed attempt used, when one was recorded;
                    // the room's current owner may have changed since that attempt.
                    let verified = if record.payload.profile_bound {
                        self.verify_hosted_group_event_absent_on_route(
                            &room.primary_gateway_id,
                            &room.room_id,
                            &record.payload.wire_id,
                            record.payload.profile.clone(),
                        )
                        .await
                    } else {
                        self.verify_hosted_group_event_absent(
                            &room.primary_gateway_id,
                            &room.room_id,
                            &record.payload.wire_id,
                        )
                        .await
                    };
                    match verified {
                        Ok(true) => {}
                        Ok(false) => {
                            let mut done = record.clone();
                            done.payload.status = OutboundIntentStatus::Completed;
                            done.payload.failure_reason = None;
                            done.updated_at = now_secs();
                            self.persist_intent(&done).await?;
                            let _ = self.sync_room_messages(conversation_id).await;
                            return Ok(());
                        }
                        Err(_) => {
                            return Err(CoreError::InvalidCommand(
                                record.payload.failure_reason.clone().unwrap_or_else(|| {
                                    "group send outcome is uncertain; cannot verify room log".into()
                                }),
                            ));
                        }
                    }
                } else {
                    return Err(CoreError::InvalidCommand(
                        record.payload.failure_reason.clone().unwrap_or_else(|| {
                            "group send outcome is uncertain or not retryable".into()
                        }),
                    ));
                }
            }
        }
        let event_id = existing
            .as_ref()
            .map(|r| r.payload.wire_id.clone())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| derive_group_event_id(intent_id));
        let tid = existing
            .as_ref()
            .and_then(|r| r.payload.thread_id.clone())
            .or_else(|| norm_opt(thread_id))
            .unwrap_or_else(|| format!("thr-{intent_id}"));

        let (bound_profile, profile_bound) = match existing.as_ref() {
            Some(r) if r.payload.profile_bound => (r.payload.profile.clone(), true),
            _ => (None, false),
        };
        let mut intent = OutboundIntent {
            intent_id: intent_id.to_string(),
            kind: OutboundIntentKind::GroupSend,
            conversation_id: conversation_id.to_string(),
            payload: OutboundIntentPayload {
                status: OutboundIntentStatus::Submitting,
                gateway_id: Some(room.primary_gateway_id.clone()),
                wire_id: event_id.clone(),
                text: clean.to_string(),
                thread_id: Some(tid.clone()),
                profile: bound_profile,
                profile_bound,
                ..Default::default()
            },
            updated_at: now_secs(),
        };
        // Persist before any group RPC so retries reuse the same `u-{intent_id}` event id.
        self.persist_intent(&intent).await?;

        let (send_res, pre_send_err): (CoreResult<()>, bool) = match room.transport {
            RoomTransportKind::HostRpc => {
                let profile = match self
                    .group_send_route(&mut intent, &room.primary_gateway_id, &room.room_id)
                    .await
                {
                    Ok(p) => p,
                    Err(err) => return Err(err),
                };
                match self.clone_ws(&room.primary_gateway_id).await {
                    Ok(ws) => (
                        ws.groups_send(
                            &room.room_id,
                            Some(&event_id),
                            clean,
                            &tid,
                            profile.as_deref(),
                        )
                        .await
                        .map(|_| ())
                        .map_err(CoreError::Hermes),
                        false,
                    ),
                    Err(err) => (Err(err), true),
                }
            }
            RoomTransportKind::MemberCopy => {
                match self.clone_http(&room.primary_gateway_id).await {
                    Ok(http) => (
                        http.post_room_copy_message(&room.room_id, &event_id, clean)
                            .await
                            .map(|_| ())
                            .map_err(CoreError::Hermes),
                        false,
                    ),
                    Err(err) => (Err(err), true),
                }
            }
            _ => {
                let msg = room
                    .subject_mismatch_notice
                    .unwrap_or_else(|| "Group is still starting; cannot send yet".to_string());
                (Err(CoreError::InvalidCommand(msg)), false)
            }
        };

        if let Err(err) = send_res {
            let (status, mut retryable) = if pre_send_err {
                (OutboundIntentStatus::FailedPreAdmission, Some(true))
            } else if matches!(
                err,
                CoreError::Hermes(homies_hermes::HermesError::RpcError { code: -32000, .. })
            ) && room.transport == RoomTransportKind::HostRpc
            {
                (OutboundIntentStatus::Submitting, None)
            } else if let CoreError::Hermes(ref h_err) = err {
                let (s, r) = classify_mutation_rpc_failure(h_err);
                (s, Some(r))
            } else {
                (OutboundIntentStatus::FailedPreAdmission, Some(false))
            };
            if status == OutboundIntentStatus::Submitting
                && room.transport == RoomTransportKind::HostRpc
            {
                // Any uncertain hosted outcome (timeout, dropped socket, `-32000`) is
                // reconciled against the room log on retry, never blindly replayed.
                retryable = None;
            }
            intent.payload.status = status;
            intent.payload.failure_reason = Some(err.to_string());
            intent.payload.failure_retryable = retryable;
            intent.updated_at = now_secs();
            self.persist_intent(&intent).await?;
            return Err(err);
        }

        intent.payload.status = OutboundIntentStatus::Completed;
        intent.payload.failure_reason = None;
        intent.payload.failure_retryable = None;
        intent.updated_at = now_secs();
        self.persist_intent(&intent).await?;
        self.set_conversation_draft(conversation_id, "").await?;
        let _ = self.sync_room_messages(conversation_id).await;
        Ok(())
    }

    pub(crate) async fn setup_gateway_multiplayer(
        &self,
        gateway_id: &str,
        profile: Option<&str>,
        interrupt: bool,
    ) -> CoreResult<()> {
        let http = self.clone_http(gateway_id).await?;
        let setup = http.post_rooms_setup(profile, interrupt).await?;
        let mut st = self.state.write().await;
        if let Some(gw) = st.gateways.get_mut(gateway_id) {
            gw.rooms_setup_ready = setup.ready;
        }
        Ok(())
    }

    pub(crate) async fn link_gateways(
        &self,
        host_gateway_id: &str,
        target_gateway_id: &str,
        mark_own: bool,
    ) -> CoreResult<()> {
        let (http_a, label_a) = self.clone_http_and_label(host_gateway_id).await?;
        let (http_b, label_b) = self.clone_http_and_label(target_gateway_id).await?;
        let _ = ensure_linked_pair(&http_a, &label_a, &http_b, &label_b, mark_own).await?;
        let _ = self.sync_one_gateway(host_gateway_id).await;
        let _ = self.sync_one_gateway(target_gateway_id).await;
        Ok(())
    }

    pub(crate) async fn set_gateway_link_own(
        &self,
        gateway_id: &str,
        link_id: &str,
        own: bool,
    ) -> CoreResult<()> {
        let http = self.clone_http(gateway_id).await?;
        let _ = http.set_link_own(link_id, own).await?;
        let _ = self.sync_one_gateway(gateway_id).await;
        Ok(())
    }

    pub(crate) async fn unlink_gateway(&self, gateway_id: &str, link_id: &str) -> CoreResult<()> {
        let http = self.clone_http(gateway_id).await?;
        let _ = http.delete_link(link_id).await?;
        let _ = self.sync_one_gateway(gateway_id).await;
        Ok(())
    }

    async fn find_room(&self, room_id: &str) -> CoreResult<UnifiedRoomState> {
        let st = self.state.read().await;
        st.rooms
            .iter()
            .find(|r| r.room_id == room_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("group '{room_id}' not found")))
    }
}
