//! Outbound intent persistence, deduplication, direct submit, and group send handling.

use std::collections::HashSet;
use std::sync::Mutex;

use homies_hermes::{
    GatewayConnection, HermesError, PromptAdmission, PromptAttachment, PromptSubmitRequest,
};
use serde_json::Value;

use crate::engine::HomiesEngine;
use crate::engine_history::DirectTarget;
use crate::engine_messaging::now_secs;
use crate::error::{CoreError, CoreResult};
use crate::history_parse::row_message_id;
use crate::instance_identity::direct_conversation_key;
use crate::message_merge::{
    build_optimistic_message, mark_submission_failed, mark_submission_pending,
    mark_submission_sent, next_seq, upsert_message,
};
use crate::store_intents::{
    classify_mutation_rpc_failure, completed_session_create_target, ensure_unlocked_intent_lookup,
    sanitize_direct_create_id, OutboundIntent, OutboundIntentStatus,
};

/// Synchronous RAII claim preventing concurrent RPC dispatches for the same `intent_id`.
pub(crate) struct IntentFlightGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    intent_id: String,
}

impl Drop for IntentFlightGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.set.lock() {
            guard.remove(&self.intent_id);
        }
    }
}

/// Derive a deterministic group `event_id` from a client `intent_id`.
pub(crate) fn derive_group_event_id(intent_id: &str) -> String {
    if intent_id.starts_with("u-") {
        intent_id.to_string()
    } else {
        format!("u-{intent_id}")
    }
}

impl HomiesEngine {
    pub(crate) fn try_claim_intent(&self, intent_id: &str) -> Option<IntentFlightGuard<'_>> {
        let mut guard = self
            .in_flight_intents
            .lock()
            .expect("in_flight_intents lock");
        if !guard.insert(intent_id.to_string()) {
            return None;
        }
        Some(IntentFlightGuard {
            set: &self.in_flight_intents,
            intent_id: intent_id.to_string(),
        })
    }

    pub(crate) async fn persist_intent(&self, intent: &OutboundIntent) -> CoreResult<()> {
        self.store.lock().expect("store lock").save_intent(intent)?;
        let mut st = self.state.write().await;
        if intent.payload.status.is_open() {
            st.open_intents
                .insert(intent.intent_id.clone(), intent.clone());
        } else {
            st.open_intents.remove(&intent.intent_id);
        }
        Ok(())
    }

    pub(crate) async fn load_intent_record(
        &self,
        intent_id: &str,
    ) -> CoreResult<Option<OutboundIntent>> {
        if let Some(open) = self.state.read().await.open_intents.get(intent_id).cloned() {
            return Ok(Some(open));
        }
        self.store
            .lock()
            .expect("store lock")
            .load_intent(intent_id)
    }

    /// Resolve the conversation id for a completed `SessionCreate` matching `intent_id`.
    pub async fn resolve_completed_session_create(
        &self,
        intent_id: &str,
    ) -> CoreResult<Option<String>> {
        ensure_unlocked_intent_lookup(self.state.read().await.locked)?;
        let clean = intent_id.trim();
        if clean.is_empty() {
            return Ok(None);
        }
        let record = self.load_intent_record(clean).await?;
        let Some(raw) = completed_session_create_target(record.as_ref(), clean) else {
            return Ok(None);
        };
        let st = self.state.read().await;
        ensure_unlocked_intent_lookup(st.locked)?;
        Ok(sanitize_direct_create_id(&st.resolve_direct_id(raw)))
    }

    /// Adopt `PromptAdmission.session_id` onto the direct chat, re-keying `dm:{owner}:{sid}`
    /// and persisted prefs, drafts, and intents when the durable session id differs.
    pub(crate) async fn adopt_admission_session(
        &self,
        current_conv_id: &str,
        gateway_id: &str,
        durable_sid: &str,
    ) -> CoreResult<String> {
        let durable_sid = durable_sid.trim();
        if durable_sid.is_empty() {
            return Ok(current_conv_id.to_string());
        }
        let (new_conv_id, migration) = {
            let mut st = self.state.write().await;
            let resolved = st.resolve_direct_id(current_conv_id);
            let target_key = direct_conversation_key(&st.gateways, gateway_id, durable_sid);
            if let Some(chat) = st.direct_chats.get_mut(&resolved) {
                chat.session_id = durable_sid.to_string();
            }
            let migration = if target_key != resolved {
                st.adopt_direct_chat(&resolved, &target_key)
            } else {
                None
            };
            (target_key, migration)
        };
        if let Some(m) = migration {
            self.persist_key_migrations(&[m]).await?;
        }
        if new_conv_id != current_conv_id {
            self.store
                .lock()
                .expect("store lock")
                .rekey_intents(current_conv_id, &new_conv_id)?;
            let mut st = self.state.write().await;
            for intent in st.open_intents.values_mut() {
                if intent.conversation_id == current_conv_id {
                    intent.conversation_id = new_conv_id.clone();
                }
            }
        }
        Ok(new_conv_id)
    }

    pub(crate) async fn stage_optimistic_direct_row(&self, conv_id: &str, intent: &OutboundIntent) {
        let mut st = self.state.write().await;
        if let Some(chat) = st.direct_chats.get_mut(conv_id) {
            let ts = now_secs();
            if let Some(ref m) = intent.payload.model {
                chat.model = Some(m.clone());
            }
            if let Some(ref r) = intent.payload.reasoning_effort {
                chat.reasoning_effort = Some(r.clone());
            }
            chat.running = true;
            chat.last_preview = Some(if intent.payload.text.is_empty() {
                "Attachment".to_string()
            } else {
                intent.payload.text.clone()
            });
            chat.updated_at = ts;
            let sub_id = &intent.payload.wire_id;
            if !mark_submission_pending(&mut chat.messages, sub_id) {
                let seq = next_seq(&chat.messages);
                let optimistic = build_optimistic_message(
                    conv_id,
                    &intent.payload.text,
                    sub_id,
                    seq,
                    ts,
                    intent.payload.attachments.clone(),
                );
                upsert_message(&mut chat.messages, optimistic);
            }
        }
    }

    pub(crate) async fn submit_direct_intent(
        &self,
        target: &DirectTarget,
        intent: &mut OutboundIntent,
    ) -> CoreResult<()> {
        let conv_id = target.conversation_id.as_str();
        let submission_id = intent.payload.wire_id.clone();
        let profile = target.profile.as_deref();
        let ws = match self.clone_ws(&target.gateway_id).await {
            Ok(ws) => ws,
            Err(err) => {
                self.record_submit_failure(
                    conv_id,
                    &submission_id,
                    intent,
                    OutboundIntentStatus::FailedPreAdmission,
                    &err.to_string(),
                    Some(true),
                )
                .await?;
                return Err(err);
            }
        };
        if !intent.payload.attachments.is_empty() && !ws.is_session_authority() {
            let msg = "attachments need a gateway that is the session authority".to_string();
            self.record_submit_failure(
                conv_id,
                &submission_id,
                intent,
                OutboundIntentStatus::FailedPreAdmission,
                &msg,
                Some(false),
            )
            .await?;
            return Err(CoreError::InvalidCommand(msg));
        }

        let target_sid = match target.runtime_session_id.clone() {
            Some(rt) if !target.needs_resubscribe => rt,
            _ => {
                self.resume_chat_for_submit(&ws, target, conv_id, &submission_id, intent)
                    .await?
            }
        };

        // `prompt.submit` takes no model or reasoning keys; changed choices go through `config.set`.
        if let Some(m) = intent
            .payload
            .model
            .as_deref()
            .filter(|m| Some(*m) != target.model.as_deref())
        {
            let _ = ws.config_set(Some(&target_sid), "model", m, profile).await;
        }
        if let Some(r) = intent
            .payload
            .reasoning_effort
            .as_deref()
            .filter(|r| Some(*r) != target.reasoning_effort.as_deref())
        {
            let _ = ws
                .config_set(Some(&target_sid), "reasoning", r, profile)
                .await;
        }

        let prompt_files: Vec<PromptAttachment> = intent
            .payload
            .attachments
            .iter()
            .map(|file| PromptAttachment {
                path: file.path.clone(),
                mime: file.mime.clone(),
            })
            .collect();
        let outcome = self
            .send_prompt_rpc(&ws, &target_sid, intent, profile, &prompt_files)
            .await;
        match outcome {
            Ok(value) => {
                let admission = PromptAdmission::from_value(&value);
                if !admission.is_acknowledged() && admission.user_row_id.is_none() {
                    let msg = "prompt.submit returned ambiguous unacknowledged response";
                    self.record_submit_failure(
                        conv_id,
                        &submission_id,
                        intent,
                        OutboundIntentStatus::Submitting,
                        msg,
                        Some(false),
                    )
                    .await?;
                    return Err(CoreError::InvalidCommand(msg.to_string()));
                }
                let mut active_conv_id = conv_id.to_string();
                if let Some(durable_sid) = admission.session_id.as_deref() {
                    active_conv_id = self
                        .adopt_admission_session(conv_id, &target.gateway_id, durable_sid)
                        .await?;
                }
                if let Some(chat) = self
                    .state
                    .write()
                    .await
                    .direct_chats
                    .get_mut(&active_conv_id)
                {
                    if let Some(generation) = admission.execution_generation {
                        chat.execution_generation = generation;
                    }
                    if admission.admission_id.is_some()
                        && (admission.status.as_deref() != Some("queued")
                            || chat.active_admission_id.is_none())
                    {
                        chat.active_admission_id = admission.admission_id.clone();
                    }
                    mark_submission_sent(
                        &mut chat.messages,
                        &submission_id,
                        admission.admission_id.as_deref(),
                        admission.user_row_id.map(|row| (row_message_id(row), row)),
                    );
                }
                intent.conversation_id = active_conv_id;
                intent.payload.admission_id = admission.admission_id.clone();
                intent.payload.status = if admission.status.as_deref() == Some("queued") {
                    OutboundIntentStatus::Queued
                } else {
                    OutboundIntentStatus::Admitted
                };
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                if admission
                    .status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("failed"))
                    && admission.admission_id.is_some()
                {
                    let updated_target = self.direct_target(&intent.conversation_id).await?;
                    self.reconcile_post_admission_failure(&updated_target, &ws, intent)
                        .await?;
                }
                self.emit_state().await;
                Ok(())
            }
            Err(HermesError::Timeout) => self.handle_submit_timeout(target, &ws, intent).await,
            Err(err) => {
                let (status, retryable) =
                    if matches!(err, HermesError::RpcError { code: -32000, .. })
                        && ws.is_session_authority()
                    {
                        (OutboundIntentStatus::Submitting, None)
                    } else {
                        let (s, r) = classify_mutation_rpc_failure(&err);
                        (s, Some(r))
                    };
                self.record_submit_failure(
                    conv_id,
                    &submission_id,
                    intent,
                    status,
                    &err.to_string(),
                    retryable,
                )
                .await?;
                Err(CoreError::Hermes(err))
            }
        }
    }

    async fn send_prompt_rpc(
        &self,
        ws: &GatewayConnection,
        target_sid: &str,
        intent: &OutboundIntent,
        profile: Option<&str>,
        prompt_files: &[PromptAttachment],
    ) -> homies_hermes::Result<Value> {
        ws.prompt_submit(&PromptSubmitRequest {
            session_id: target_sid,
            text: &intent.payload.text,
            submission_id: Some(&intent.payload.wire_id),
            profile,
            attachments: prompt_files,
            queued: false,
            model_override: None,
        })
        .await
    }

    async fn resume_chat_for_submit(
        &self,
        ws: &GatewayConnection,
        target: &DirectTarget,
        conv_id: &str,
        submission_id: &str,
        intent: &mut OutboundIntent,
    ) -> CoreResult<String> {
        let snap = match ws
            .session_resume(&target.session_id, target.profile.as_deref())
            .await
        {
            Ok(snap) => snap,
            Err(err) => {
                let retryable = matches!(
                    err,
                    HermesError::Disconnected
                        | HermesError::Timeout
                        | HermesError::Closed
                        | HermesError::WebSocket(_)
                        | HermesError::RpcError { code: -32000, .. }
                );
                let detail = err.to_string();
                self.record_submit_failure(
                    conv_id,
                    submission_id,
                    intent,
                    OutboundIntentStatus::FailedPreAdmission,
                    &detail,
                    Some(retryable),
                )
                .await?;
                return Err(CoreError::Hermes(err));
            }
        };
        let live = snap
            .get("session_id")
            .or_else(|| snap.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&target.session_id)
            .to_string();
        let gen_val = snap.get("execution_generation").and_then(Value::as_i64);
        if let Some(chat) = self.state.write().await.direct_chats.get_mut(conv_id) {
            chat.runtime_session_id = Some(live.clone());
            chat.needs_resubscribe = false;
            if let Some(gv) = gen_val {
                chat.execution_generation = gv;
            }
        }
        Ok(live)
    }

    async fn record_submit_failure(
        &self,
        conv_id: &str,
        submission_id: &str,
        intent: &mut OutboundIntent,
        status: OutboundIntentStatus,
        reason: &str,
        retryable: Option<bool>,
    ) -> CoreResult<()> {
        if let Some(chat) = self.state.write().await.direct_chats.get_mut(conv_id) {
            mark_submission_failed(&mut chat.messages, submission_id);
            chat.running = false;
        }
        intent.payload.status = status;
        intent.payload.failure_reason = Some(reason.to_string());
        intent.payload.failure_retryable = retryable;
        intent.updated_at = now_secs();
        self.persist_intent(intent).await?;
        self.emit_state().await;
        Ok(())
    }
}
