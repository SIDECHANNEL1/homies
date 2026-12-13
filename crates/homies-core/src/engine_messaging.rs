//! Conversation opening, history loading, and unified messaging for `HomiesEngine`.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use uuid::Uuid;

use crate::dto_commands::AttachmentInput;
use crate::dto_views::RoomTransportKind;
use crate::engine::HomiesEngine;
use crate::engine_config::norm_opt;
use crate::error::{CoreError, CoreResult};
use crate::instance_identity::direct_conversation_key;
use crate::state::DirectChatRecord;
use crate::store_intents::{
    classify_mutation_rpc_failure, validate_direct_send_binding, validate_session_create_binding,
    OutboundIntent, OutboundIntentKind, OutboundIntentPayload, OutboundIntentStatus,
};

/// Inputs for dispatching a 1:1 or group message through [`HomiesEngine`].
pub(crate) struct SendMessageInput<'a> {
    pub conversation_id: &'a str,
    pub text: &'a str,
    pub thread_id: Option<&'a str>,
    pub model: Option<&'a str>,
    pub reasoning_effort: Option<&'a str>,
    pub attachments: &'a [AttachmentInput],
    pub intent_id: Option<&'a str>,
}

impl HomiesEngine {
    pub(crate) async fn open_conversation(&self, conversation_id: &str) -> CoreResult<()> {
        let conversation_id = {
            let mut st = self.state.write().await;
            let resolved = st.resolve_direct_id(conversation_id);
            st.open_conversation_id = Some(resolved.clone());
            resolved
        };
        if conversation_id.starts_with("room:") {
            self.sync_room_messages(&conversation_id).await?;
        } else {
            self.load_direct_history(&conversation_id, false).await?;
        }
        Ok(())
    }

    pub(crate) async fn load_more_messages(&self, conversation_id: &str) -> CoreResult<()> {
        if conversation_id.starts_with("room:") {
            return self.sync_room_messages(conversation_id).await;
        }
        self.load_direct_history(conversation_id, true).await
    }

    pub(crate) async fn create_direct_chat(
        &self,
        gateway_id: &str,
        profile: Option<&str>,
        title: Option<&str>,
        model: Option<&str>,
        reasoning_effort: Option<&str>,
        intent_id: Option<&str>,
    ) -> CoreResult<()> {
        let request_id = norm_opt(intent_id).unwrap_or_else(|| Uuid::new_v4().to_string());
        let clean_profile = norm_opt(profile);
        let clean_title = norm_opt(title).unwrap_or_default();
        let clean_model = norm_opt(model);
        let clean_effort = norm_opt(reasoning_effort);

        let Some(_flight) = self.try_claim_intent(&request_id) else {
            if let Some(open) = self.state.read().await.open_intents.get(&request_id) {
                validate_session_create_binding(
                    open,
                    gateway_id,
                    &clean_profile,
                    &clean_title,
                    &clean_model,
                    &clean_effort,
                )?;
            }
            return Ok(());
        };
        if let Some(mut existing) = self.load_intent_record(&request_id).await? {
            validate_session_create_binding(
                &existing,
                gateway_id,
                &clean_profile,
                &clean_title,
                &clean_model,
                &clean_effort,
            )?;
            match existing.payload.status {
                OutboundIntentStatus::Completed => return Ok(()),
                OutboundIntentStatus::FailedPreAdmission
                    if existing.payload.failure_retryable == Some(true)
                        && !existing.payload.wire_id.trim().is_empty() =>
                {
                    existing.payload.status = OutboundIntentStatus::Submitting;
                    existing.updated_at = now_secs();
                    self.persist_intent(&existing).await?;
                    return self.execute_create_direct_chat(&mut existing).await;
                }
                _ => {
                    return Err(CoreError::InvalidCommand(
                        existing.payload.failure_reason.unwrap_or_else(|| {
                            "session.create outcome is uncertain or not retryable".into()
                        }),
                    ));
                }
            }
        }
        let mut intent = OutboundIntent {
            intent_id: request_id.clone(),
            kind: OutboundIntentKind::SessionCreate,
            conversation_id: format!("pending:create:{gateway_id}"),
            payload: OutboundIntentPayload {
                status: OutboundIntentStatus::Submitting,
                gateway_id: Some(gateway_id.to_string()),
                wire_id: request_id,
                profile: clean_profile,
                model: clean_model,
                reasoning_effort: clean_effort,
                text: clean_title,
                ..Default::default()
            },
            updated_at: now_secs(),
        };
        self.persist_intent(&intent).await?;
        self.execute_create_direct_chat(&mut intent).await
    }

    pub(crate) async fn execute_create_direct_chat(
        &self,
        intent: &mut OutboundIntent,
    ) -> CoreResult<()> {
        let prior_selection = self.state.read().await.open_conversation_id.clone();
        let gateway_id = intent.payload.gateway_id.clone().unwrap_or_default();
        let request_id = intent.payload.wire_id.clone();
        if request_id.trim().is_empty() {
            return Err(CoreError::InvalidCommand(
                "session.create requires a non-empty idempotency key".into(),
            ));
        }
        let profile = intent.payload.profile.clone();
        let title = norm_opt(Some(&intent.payload.text));
        let model = intent.payload.model.clone();
        let reasoning_effort = intent.payload.reasoning_effort.clone();

        // Create through the canonical alias so the new chat's events arrive on its I/O alias.
        let io_gateway = self.canonical_gateway_id(&gateway_id).await;
        let ws = match self.clone_ws(&io_gateway).await {
            Ok(ws) => ws,
            Err(err) => {
                intent.payload.status = OutboundIntentStatus::FailedPreAdmission;
                intent.payload.failure_reason = Some(err.to_string());
                intent.payload.failure_retryable = Some(true);
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                return Err(err);
            }
        };
        let res = match ws
            .session_create(
                Some(&request_id),
                title.as_deref(),
                profile.as_deref(),
                model.as_deref(),
                reasoning_effort.as_deref(),
            )
            .await
        {
            Ok(res) => res,
            Err(err) => {
                let (status, retryable) = classify_mutation_rpc_failure(&err);
                intent.payload.status = status;
                intent.payload.failure_reason = Some(err.to_string());
                intent.payload.failure_retryable = Some(retryable);
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                return Err(CoreError::Hermes(err));
            }
        };
        let Some(runtime_sid) = res
            .get("session_id")
            .or_else(|| res.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            let msg = "session.create returned no session_id".to_string();
            intent.payload.status = OutboundIntentStatus::Submitting;
            intent.payload.failure_reason = Some(msg.clone());
            intent.payload.failure_retryable = Some(false);
            intent.updated_at = now_secs();
            self.persist_intent(intent).await?;
            return Err(CoreError::InvalidCommand(msg));
        };
        let stored_sid = res
            .get("stored_session_id")
            .or_else(|| res.get("session_key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&runtime_sid)
            .to_string();
        let chat_title = title.unwrap_or_default();
        let conv_id = {
            let mut st = self.state.write().await;
            let conv_id = direct_conversation_key(&st.gateways, &io_gateway, &stored_sid);
            if runtime_sid != stored_sid {
                let staged_gw = format!("dm:{io_gateway}:{runtime_sid}");
                let staged_canon = direct_conversation_key(&st.gateways, &io_gateway, &runtime_sid);
                st.direct_aliases.insert(staged_gw, conv_id.clone());
                st.direct_aliases.insert(staged_canon, conv_id.clone());
            }
            let chat = st.direct_chats.entry(conv_id.clone()).or_insert_with(|| {
                DirectChatRecord::new(&conv_id, &io_gateway, &stored_sid, &chat_title)
            });
            chat.runtime_session_id = Some(runtime_sid);
            chat.needs_resubscribe = false;
            if chat.title.is_empty() && !chat_title.is_empty() {
                chat.title = chat_title;
            }
            if profile.is_some() {
                chat.profile = profile;
            }
            if model.is_some() {
                chat.model = model;
            }
            if reasoning_effort.is_some() {
                chat.reasoning_effort = reasoning_effort;
            }
            chat.updated_at = now_secs();
            if st.open_conversation_id == prior_selection {
                st.open_conversation_id = Some(conv_id.clone());
            }
            conv_id
        };
        intent.conversation_id = conv_id;
        intent.payload.status = OutboundIntentStatus::Completed;
        intent.payload.failure_reason = None;
        intent.payload.failure_retryable = None;
        intent.updated_at = now_secs();
        self.persist_intent(intent).await?;

        let _ = self.sync_one_gateway(&io_gateway).await;

        Ok(())
    }

    pub(crate) async fn send_message(&self, input: SendMessageInput<'_>) -> CoreResult<()> {
        let clean = input.text.trim();
        if clean.is_empty() && input.attachments.is_empty() {
            return Err(CoreError::InvalidCommand(
                "message text must not be empty".to_string(),
            ));
        }
        let intent_id = norm_opt(input.intent_id).unwrap_or_else(|| Uuid::new_v4().to_string());
        let is_room = input.conversation_id.starts_with("room:");
        let Some(_flight) = self.try_claim_intent(&intent_id) else {
            let st = self.state.read().await;
            if let Some(open) = st.open_intents.get(&intent_id) {
                let expected_kind = if is_room {
                    OutboundIntentKind::GroupSend
                } else {
                    OutboundIntentKind::DirectSend
                };
                let open_conv = st.resolve_direct_id(&open.conversation_id);
                let arg_conv = st.resolve_direct_id(input.conversation_id);
                if open.kind != expected_kind || open_conv != arg_conv || open.payload.text != clean
                {
                    return Err(CoreError::InvalidCommand(
                        "intent_id is already bound to a different target or message".into(),
                    ));
                }
            }
            return Ok(());
        };

        if is_room {
            if !input.attachments.is_empty() {
                return Err(CoreError::InvalidCommand(
                    "attachments are not supported in group chats yet".to_string(),
                ));
            }
            return self
                .send_group_message(input.conversation_id, clean, input.thread_id, &intent_id)
                .await;
        }

        let target = self.direct_target(input.conversation_id).await?;
        let conv_id = target.conversation_id.clone();
        if let Some(record) = self.load_intent_record(&intent_id).await? {
            let existing_conv = self
                .state
                .read()
                .await
                .resolve_direct_id(&record.conversation_id);
            if existing_conv != conv_id {
                return Err(CoreError::InvalidCommand(
                    "intent_id is already bound to a different target or message".into(),
                ));
            }
            let decoded = crate::attachments::decode_attachments(input.attachments)?;
            validate_direct_send_binding(
                &record,
                clean,
                &norm_opt(input.model),
                &norm_opt(input.reasoning_effort),
                &decoded,
            )?;
            return match record.payload.status {
                OutboundIntentStatus::Queued
                | OutboundIntentStatus::Admitted
                | OutboundIntentStatus::Completed
                | OutboundIntentStatus::Cancelled => Ok(()),
                OutboundIntentStatus::FailedPartial => Err(CoreError::InvalidCommand(
                    "turn produced partial side effects; start a new prompt to retry".into(),
                )),
                OutboundIntentStatus::Submitting
                | OutboundIntentStatus::FailedPreAdmission
                | OutboundIntentStatus::FailedUnprocessed => {
                    self.retry_direct_intent(&conv_id, record).await
                }
            };
        }

        let stored = self.store_outgoing_attachments(input.attachments).await?;
        let mut intent = OutboundIntent {
            intent_id: intent_id.clone(),
            kind: OutboundIntentKind::DirectSend,
            conversation_id: conv_id.clone(),
            payload: OutboundIntentPayload {
                status: OutboundIntentStatus::Submitting,
                gateway_id: Some(target.gateway_id.clone()),
                wire_id: intent_id,
                text: clean.to_string(),
                profile: target.profile.clone(),
                model: norm_opt(input.model),
                reasoning_effort: norm_opt(input.reasoning_effort),
                attachments: stored,
                ..Default::default()
            },
            updated_at: now_secs(),
        };
        // Persist the outbound intent before any gateway RPC so retries and restarts stay safe.
        self.persist_intent(&intent).await?;
        self.stage_optimistic_direct_row(&conv_id, &intent).await;
        self.set_conversation_draft(&conv_id, "").await?;
        self.emit_state().await;

        self.submit_direct_intent(&target, &mut intent).await
    }

    pub(crate) async fn stop_conversation(&self, conversation_id: &str) -> CoreResult<()> {
        if conversation_id.starts_with("room:") {
            let rid = conversation_id
                .strip_prefix("room:")
                .unwrap_or(conversation_id);
            let room = self
                .state
                .read()
                .await
                .rooms
                .iter()
                .find(|r| r.room_id == rid)
                .cloned()
                .ok_or_else(|| CoreError::NotFound(format!("group '{rid}' not found")))?;
            if room.transport == RoomTransportKind::HostRpc {
                let profile = self
                    .hosted_room_profile(&room.primary_gateway_id, rid)
                    .await?;
                let ws = self.clone_ws(&room.primary_gateway_id).await?;
                let _ = ws.groups_stop(rid, None, profile.as_deref()).await?;
                let _ = self.sync_room_messages(conversation_id).await;
            }
            return Ok(());
        }

        let target = self.direct_target(conversation_id).await?;
        let sid = target
            .runtime_session_id
            .as_deref()
            .unwrap_or(&target.session_id);
        let ws = self.clone_ws(&target.gateway_id).await?;
        let _ = ws
            .session_interrupt(sid, target.execution_generation, target.profile.as_deref())
            .await?;
        Ok(())
    }
}

pub(crate) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "engine_messaging_test.rs"]
mod tests;
