//! Post-admission receipt reconciliation, retry decisions, and queued prompt cancellation.

use homies_hermes::{GatewayConnection, HermesError, PromptOutcome, PromptReceipt};
use uuid::Uuid;

use crate::engine::HomiesEngine;
use crate::engine_history::DirectTarget;
use crate::engine_messaging::now_secs;
use crate::error::{CoreError, CoreResult};
use crate::history_parse::row_message_id;
use crate::message_merge::mark_submission_sent;
use crate::store_intents::{
    OutboundIntent, OutboundIntentKind, OutboundIntentPayload, OutboundIntentStatus,
};

impl HomiesEngine {
    pub(crate) async fn retry_submission(
        &self,
        conversation_id: &str,
        intent_id: &str,
    ) -> CoreResult<()> {
        let Some(_flight) = self.try_claim_intent(intent_id) else {
            return Ok(());
        };
        let mut intent = self
            .load_intent_record(intent_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("intent '{intent_id}' not found")))?;

        match intent.kind {
            OutboundIntentKind::GroupSend => {
                if !intent.payload.status.is_open() {
                    return Ok(());
                }
                if !conversation_id.trim().is_empty()
                    && !intent.conversation_id.is_empty()
                    && conversation_id.trim() != intent.conversation_id
                {
                    return Err(CoreError::InvalidCommand(
                        "intent_id is bound to a different group conversation".into(),
                    ));
                }
                let conv = if intent.conversation_id.is_empty() {
                    conversation_id.to_string()
                } else {
                    intent.conversation_id.clone()
                };
                self.send_group_message(
                    &conv,
                    &intent.payload.text,
                    intent.payload.thread_id.as_deref(),
                    &intent.intent_id,
                )
                .await
            }
            OutboundIntentKind::SessionCreate => {
                if intent.payload.status == OutboundIntentStatus::Completed {
                    return Ok(());
                }
                if intent.payload.status != OutboundIntentStatus::FailedPreAdmission
                    || intent.payload.failure_retryable != Some(true)
                    || intent.payload.wire_id.trim().is_empty()
                {
                    return Err(CoreError::InvalidCommand(
                        intent.payload.failure_reason.unwrap_or_else(|| {
                            "session.create outcome is uncertain or not retryable".into()
                        }),
                    ));
                }
                intent.payload.status = OutboundIntentStatus::Submitting;
                intent.updated_at = now_secs();
                self.persist_intent(&intent).await?;
                self.execute_create_direct_chat(&mut intent).await
            }
            OutboundIntentKind::QueuedCancel => {
                let adm = intent
                    .payload
                    .admission_id
                    .as_deref()
                    .unwrap_or(&intent.payload.wire_id);
                self.cancel_queued_prompt_inner(&intent.conversation_id, adm)
                    .await
            }
            OutboundIntentKind::DirectSend => {
                self.retry_direct_intent(conversation_id, intent).await
            }
        }
    }

    pub(crate) async fn retry_direct_intent(
        &self,
        conversation_id: &str,
        mut intent: OutboundIntent,
    ) -> CoreResult<()> {
        if !conversation_id.trim().is_empty() && !intent.conversation_id.is_empty() {
            let st = self.state.read().await;
            if st.resolve_direct_id(conversation_id.trim())
                != st.resolve_direct_id(&intent.conversation_id)
            {
                return Err(CoreError::InvalidCommand(
                    "intent_id is bound to a different conversation".into(),
                ));
            }
        }
        if intent.payload.status == OutboundIntentStatus::FailedPartial
            || intent.payload.partial_side_effects
        {
            return Err(CoreError::InvalidCommand(
                "turn produced partial side effects; start a new prompt to retry".into(),
            ));
        }
        // `failure_retryable == Some(false)` is not rejected up front: a stored
        // receipt may still settle the intent, so reconciliation below runs first
        // and the retryable check after it rejects whatever remains unsettled.
        if intent.payload.wire_id.trim().is_empty() {
            return Err(CoreError::InvalidCommand(
                "submission cannot be retried without a stable idempotency key".into(),
            ));
        }
        let target = match self.direct_target(&intent.conversation_id).await {
            Ok(t) => t,
            Err(_) => self.direct_target(conversation_id).await?,
        };
        if let Some(adm_id) = intent.payload.admission_id.clone() {
            let ws = self.clone_ws(&target.gateway_id).await?;
            let receipt = ws.prompt_receipt(&adm_id, true).await?;
            return self
                .decide_after_receipt(&target, &mut intent, &adm_id, receipt)
                .await;
        }
        if intent.payload.status == OutboundIntentStatus::Submitting {
            let ws = self.clone_ws(&target.gateway_id).await?;
            if ws.is_session_authority() {
                let wire_id = intent.payload.wire_id.clone();
                let verified = ws
                    .prompt_receipt(&wire_id, true)
                    .await
                    .ok()
                    .filter(|r| !matches!(r.outcome, PromptOutcome::Other(_)));
                if let Some(receipt) = verified {
                    return self
                        .decide_after_receipt(&target, &mut intent, &wire_id, receipt)
                        .await;
                }
            }
            return Err(CoreError::InvalidCommand(
                intent.payload.failure_reason.unwrap_or_else(|| {
                    "prompt outcome is uncertain; start a new prompt to retry".into()
                }),
            ));
        }
        if intent.payload.failure_retryable != Some(true) {
            return Err(CoreError::InvalidCommand(
                intent
                    .payload
                    .failure_reason
                    .unwrap_or_else(|| "submission is not verified safe to retry".into()),
            ));
        }

        self.resubmit_same_intent(&target, &mut intent).await
    }

    async fn resubmit_same_intent(
        &self,
        target: &DirectTarget,
        intent: &mut OutboundIntent,
    ) -> CoreResult<()> {
        intent.payload.status = OutboundIntentStatus::Submitting;
        intent.payload.failure_reason = None;
        intent.updated_at = now_secs();
        self.persist_intent(intent).await?;
        self.stage_optimistic_direct_row(&target.conversation_id, intent)
            .await;
        self.emit_state().await;
        self.submit_direct_intent(target, intent).await
    }

    async fn decide_after_receipt(
        &self,
        target: &DirectTarget,
        intent: &mut OutboundIntent,
        adm_id: &str,
        receipt: PromptReceipt,
    ) -> CoreResult<()> {
        if let Some(adm) = receipt.admission_id.clone() {
            intent.payload.admission_id = Some(adm);
        }
        if let Some(durable_sid) = receipt.session_id.as_deref() {
            intent.conversation_id = self
                .adopt_admission_session(&target.conversation_id, &target.gateway_id, durable_sid)
                .await?;
        }
        // Apply the receipt to the post-adoption key: adoption may have moved the
        // chat record off `target.conversation_id` onto the durable session key.
        let partial = self
            .apply_receipt_to_chat(&intent.conversation_id.clone(), intent, &receipt)
            .await;

        match receipt.outcome {
            PromptOutcome::Queued | PromptOutcome::Running => {
                intent.payload.status = if matches!(receipt.outcome, PromptOutcome::Queued) {
                    OutboundIntentStatus::Queued
                } else {
                    OutboundIntentStatus::Admitted
                };
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                self.emit_state().await;
                Ok(())
            }
            PromptOutcome::Completed => {
                intent.payload.status = OutboundIntentStatus::Completed;
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                self.emit_state().await;
                Ok(())
            }
            PromptOutcome::Interrupted => {
                if partial {
                    self.mark_partial_failure(intent, receipt.failure_reason)
                        .await
                } else {
                    intent.payload.status = OutboundIntentStatus::Cancelled;
                    intent.updated_at = now_secs();
                    self.persist_intent(intent).await?;
                    self.emit_state().await;
                    Ok(())
                }
            }
            PromptOutcome::Failed => {
                if partial {
                    return self
                        .mark_partial_failure(intent, receipt.failure_reason)
                        .await;
                }
                if receipt.failure_retryable == Some(false) {
                    intent.payload.status = OutboundIntentStatus::FailedUnprocessed;
                    intent.payload.failure_reason = receipt.failure_reason.clone();
                    intent.payload.failure_retryable = Some(false);
                    intent.updated_at = now_secs();
                    self.persist_intent(intent).await?;
                    self.emit_state().await;
                    return Err(CoreError::InvalidCommand(
                        receipt
                            .failure_reason
                            .unwrap_or_else(|| "failed turn is not retryable".into()),
                    ));
                }
                if receipt.user_row_id.is_some() {
                    // Closed unprocessed admission with persisted user row: fork a fresh intent.
                    intent.payload.status = OutboundIntentStatus::Completed;
                    intent.updated_at = now_secs();
                    self.persist_intent(intent).await?;
                    let updated_target = self.direct_target(&intent.conversation_id).await?;
                    let new_id = Uuid::new_v4().to_string();
                    let mut forked = OutboundIntent {
                        intent_id: new_id.clone(),
                        kind: OutboundIntentKind::DirectSend,
                        conversation_id: updated_target.conversation_id.clone(),
                        payload: OutboundIntentPayload {
                            status: OutboundIntentStatus::Submitting,
                            gateway_id: Some(updated_target.gateway_id.clone()),
                            wire_id: new_id,
                            text: intent.payload.text.clone(),
                            profile: intent.payload.profile.clone(),
                            model: intent.payload.model.clone(),
                            reasoning_effort: intent.payload.reasoning_effort.clone(),
                            attachments: intent.payload.attachments.clone(),
                            retry_of_admission_id: Some(adm_id.to_string()),
                            ..Default::default()
                        },
                        updated_at: now_secs(),
                    };
                    self.resubmit_same_intent(&updated_target, &mut forked)
                        .await
                } else {
                    let updated_target = self.direct_target(&intent.conversation_id).await?;
                    self.resubmit_same_intent(&updated_target, intent).await
                }
            }
            PromptOutcome::Other(_) => Err(CoreError::InvalidCommand(
                "prompt receipt returned unrecognized outcome; refusing uncertain replay".into(),
            )),
        }
    }

    pub(crate) async fn reconcile_post_admission_failure(
        &self,
        target: &DirectTarget,
        ws: &GatewayConnection,
        intent: &mut OutboundIntent,
    ) -> CoreResult<()> {
        let Some(adm_id) = intent.payload.admission_id.clone() else {
            return Ok(());
        };
        let receipt = ws.prompt_receipt(&adm_id, true).await?;
        let partial = self
            .apply_receipt_to_chat(&target.conversation_id, intent, &receipt)
            .await;
        if partial {
            intent.payload.status = OutboundIntentStatus::FailedPartial;
            intent.payload.partial_side_effects = true;
            intent.payload.failure_retryable = Some(false);
        } else {
            intent.payload.status = OutboundIntentStatus::FailedUnprocessed;
            intent.payload.failure_retryable = receipt.failure_retryable;
        }
        intent.payload.failure_reason = receipt.failure_reason.clone();
        intent.updated_at = now_secs();
        self.persist_intent(intent).await?;
        self.emit_state().await;
        Err(CoreError::InvalidCommand(
            receipt
                .failure_reason
                .unwrap_or_else(|| "prompt failed after admission".into()),
        ))
    }

    async fn apply_receipt_to_chat(
        &self,
        conv_id: &str,
        intent: &OutboundIntent,
        receipt: &PromptReceipt,
    ) -> bool {
        let mut st = self.state.write().await;
        let Some(chat) = st.direct_chats.get_mut(conv_id) else {
            return receipt.partial_side_effects;
        };
        if let Some(row) = receipt.user_row_id {
            mark_submission_sent(
                &mut chat.messages,
                &intent.payload.wire_id,
                receipt
                    .admission_id
                    .as_deref()
                    .or(intent.payload.admission_id.as_deref()),
                Some((row_message_id(row), row)),
            );
        }
        let has_tools = !chat.tool_events.is_empty()
            || intent.payload.admission_id.as_deref().is_some_and(|adm| {
                chat.messages
                    .iter()
                    .any(|m| m.admission_id.as_deref() == Some(adm) && !m.tool_events.is_empty())
            });
        if matches!(receipt.outcome, PromptOutcome::Running) {
            chat.running = true;
        } else if receipt.is_terminal() {
            chat.running = false;
        }
        receipt.partial_side_effects || has_tools
    }

    async fn mark_partial_failure(
        &self,
        intent: &mut OutboundIntent,
        reason: Option<String>,
    ) -> CoreResult<()> {
        intent.payload.status = OutboundIntentStatus::FailedPartial;
        intent.payload.partial_side_effects = true;
        intent.payload.failure_reason = reason.clone();
        intent.payload.failure_retryable = Some(false);
        intent.updated_at = now_secs();
        self.persist_intent(intent).await?;
        self.emit_state().await;
        Err(CoreError::InvalidCommand(reason.unwrap_or_else(|| {
            "turn failed after executing tools; start a new prompt to retry".into()
        })))
    }

    pub(crate) async fn cancel_queued_prompt(
        &self,
        conversation_id: &str,
        admission_id: &str,
    ) -> CoreResult<()> {
        let claim_key = format!("cancel:{admission_id}");
        let Some(_flight) = self.try_claim_intent(&claim_key) else {
            return Ok(());
        };
        self.cancel_queued_prompt_inner(conversation_id, admission_id)
            .await
    }

    async fn cancel_queued_prompt_inner(
        &self,
        conversation_id: &str,
        admission_id: &str,
    ) -> CoreResult<()> {
        let target = self.direct_target(conversation_id).await?;
        let sid = target
            .runtime_session_id
            .as_deref()
            .unwrap_or(&target.session_id);
        let ws = self.clone_ws(&target.gateway_id).await?;
        match ws.prompt_cancel(sid, admission_id).await {
            Ok(val) => {
                if val.get("status").and_then(|s| s.as_str()) == Some("already_started") {
                    return Err(CoreError::InvalidCommand(
                        "queued prompt has already started running".into(),
                    ));
                }
            }
            Err(err) if is_idempotent_cancel_error(&err) => {}
            Err(err) => return Err(CoreError::Hermes(err)),
        }

        let matching: Vec<OutboundIntent> = self
            .state
            .read()
            .await
            .open_intents
            .values()
            .filter(|i| i.payload.admission_id.as_deref() == Some(admission_id))
            .cloned()
            .collect();
        for mut intent in matching {
            intent.payload.status = OutboundIntentStatus::Cancelled;
            intent.updated_at = now_secs();
            self.persist_intent(&intent).await?;
        }
        self.emit_state().await;
        Ok(())
    }
}

fn is_idempotent_cancel_error(err: &HermesError) -> bool {
    matches!(err, HermesError::RpcError { message, .. } if {
        let lower = message.to_ascii_lowercase();
        lower.contains("not_found")
            || lower.contains("not found")
            || lower.contains("unknown admission")
            || lower.contains("already_cancelled")
            || lower.contains("already_canceled")
    })
}
