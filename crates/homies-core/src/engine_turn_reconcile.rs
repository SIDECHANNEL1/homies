//! Engine-level session resume, replay, and `prompt.receipt` reconciliation helpers.

use homies_hermes::{GatewayConnection, PromptOutcome, PromptReceipt};
use serde_json::{json, Value};

use crate::dto_views::ToolEventView;
use crate::engine::HomiesEngine;
use crate::engine_history::{apply_resume_snapshot, DirectTarget};
use crate::engine_messaging::now_secs;
use crate::error::{CoreError, CoreResult};
use crate::instance_identity::same_backend;
use crate::store_intents::{OutboundIntent, OutboundIntentKind, OutboundIntentStatus};
use crate::turn_complete::{seal_open_turn, unix_now};
use crate::turn_reconcile::{parse_replay_events, reconcile_direct_turn, AuthoritativeTurnState};

impl HomiesEngine {
    /// Reconcile every open or unsubscribed direct chat on `gateway_id` after connect or replay gap.
    pub(crate) async fn reconcile_gateway_sessions(&self, gateway_id: &str) -> CoreResult<()> {
        let ws = self.clone_ws(gateway_id).await?;
        self.reconcile_gateway_sessions_with_ws(gateway_id, &ws)
            .await
    }

    /// Reconcile every open or unsubscribed direct chat on `gateway_id` using `ws`.
    pub(crate) async fn reconcile_gateway_sessions_with_ws(
        &self,
        gateway_id: &str,
        ws: &GatewayConnection,
    ) -> CoreResult<()> {
        let conv_ids: Vec<String> = {
            let mut st = self.state.write().await;
            let open_intent_convs: Vec<(String, Option<String>)> = st
                .open_intents
                .values()
                .filter(|i| {
                    i.kind == OutboundIntentKind::DirectSend
                        && i.payload.gateway_id.as_deref() == Some(gateway_id)
                })
                .map(|i| (i.conversation_id.clone(), i.payload.admission_id.clone()))
                .collect();
            for (cid, adm) in &open_intent_convs {
                if let (Some(adm_id), Some(chat)) = (adm, st.direct_chats.get_mut(cid)) {
                    if chat.active_admission_id.is_none() {
                        chat.active_admission_id = Some(adm_id.clone());
                    }
                }
            }
            let mut ids: Vec<String> = st
                .direct_chats
                .values()
                .filter(|chat| {
                    same_backend(&st.gateways, &chat.gateway_id, gateway_id)
                        && (chat.needs_resubscribe
                            || chat.running
                            || chat.active_admission_id.is_some())
                })
                .map(|chat| chat.conversation_id.clone())
                .collect();
            for (cid, _) in open_intent_convs {
                if st.direct_chats.contains_key(&cid) && !ids.contains(&cid) {
                    ids.push(cid);
                }
            }
            ids
        };

        for conv_id in conv_ids {
            let _ = self.reconcile_chat_with_ws(&conv_id, ws).await;
        }
        Ok(())
    }

    /// Resume one chat, replay missed events when the replay epoch matches, and check its receipt.
    pub(crate) async fn reconcile_chat_with_ws(
        &self,
        conv_id: &str,
        ws: &GatewayConnection,
    ) -> CoreResult<AuthoritativeTurnState> {
        let (session_id, profile, last_seq, prev_epoch, admission_id) = {
            let st = self.state.read().await;
            let resolved = st.resolve_direct_id(conv_id);
            let Some(chat) = st.direct_chats.get(&resolved) else {
                return Ok(AuthoritativeTurnState::Idle);
            };
            let intent_adm = st
                .open_intents
                .values()
                .find(|i| {
                    i.kind == OutboundIntentKind::DirectSend
                        && i.conversation_id == resolved
                        && i.payload.admission_id.is_some()
                })
                .and_then(|i| i.payload.admission_id.clone());
            (
                chat.session_id.clone(),
                chat.profile.clone(),
                chat.last_event_seq,
                chat.replay_epoch.clone(),
                chat.active_admission_id.clone().or(intent_adm),
            )
        };

        let snap = ws.session_resume(&session_id, profile.as_deref()).await?;
        let live_sid = snap
            .get("session_id")
            .or_else(|| snap.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&session_id)
            .to_string();
        let resume_epoch = snap
            .get("replay_epoch")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| ws.ready_payload().replay_epoch.clone());
        let resume_running = snap.get("running").and_then(Value::as_bool);
        let resume_seq = snap
            .get("last_seq")
            .or_else(|| snap.get("latest_seq"))
            .and_then(Value::as_i64);
        let epoch_matches = match (&prev_epoch, &resume_epoch) {
            (Some(prev), Some(curr)) => prev == curr,
            _ => true,
        };

        let replayed = if epoch_matches {
            ws.session_events_since(&live_sid, last_seq, profile.as_deref())
                .await
                .ok()
                .map(|val| parse_replay_events(&val))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let receipt = if let Some(adm_id) = admission_id.as_deref() {
            ws.prompt_receipt(adm_id, true).await.ok()
        } else {
            None
        };

        let result = {
            let mut st = self.state.write().await;
            let resolved = st.resolve_direct_id(conv_id);
            let Some(chat) = st.direct_chats.get_mut(&resolved) else {
                return Ok(AuthoritativeTurnState::Idle);
            };
            chat.runtime_session_id = Some(live_sid);
            chat.needs_resubscribe = false;
            if let Some(gen_val) = snap.get("execution_generation").and_then(Value::as_i64) {
                chat.execution_generation = gen_val;
            }
            if let Some(epoch) = resume_epoch {
                chat.replay_epoch = Some(epoch);
            }
            let res = reconcile_direct_turn(chat, &replayed, receipt.as_ref(), unix_now());
            if let Some(seq) = resume_seq {
                chat.last_event_seq = chat.last_event_seq.max(seq);
            }
            if admission_id.is_none()
                && resume_running == Some(false)
                && chat.running
                && !res.state.is_terminal()
            {
                seal_open_turn(chat, None, unix_now());
            }
            if !epoch_matches || res.state.is_terminal() {
                let _ = apply_resume_snapshot(chat, &snap);
            }
            res
        };

        if let Some(ref r) = receipt {
            self.sync_intents_for_receipt(conv_id, r).await?;
        }
        Ok(result.state)
    }

    /// Reconcile a `prompt.submit` timeout via `prompt.receipt` without falsely marking failed.
    pub(crate) async fn handle_submit_timeout(
        &self,
        target: &DirectTarget,
        ws: &GatewayConnection,
        intent: &mut OutboundIntent,
    ) -> CoreResult<()> {
        let lookup_id = intent
            .payload
            .admission_id
            .clone()
            .unwrap_or_else(|| intent.payload.wire_id.clone());
        let verified_receipt = if ws.is_session_authority() {
            ws.prompt_receipt(&lookup_id, true)
                .await
                .ok()
                .filter(|r| !matches!(r.outcome, PromptOutcome::Other(_)))
        } else {
            None
        };
        match verified_receipt {
            Some(receipt) => {
                if let Some(durable_sid) = receipt.session_id.as_deref() {
                    intent.conversation_id = self
                        .adopt_admission_session(
                            &target.conversation_id,
                            &target.gateway_id,
                            durable_sid,
                        )
                        .await?;
                }
                if let Some(adm) = receipt.admission_id.clone() {
                    intent.payload.admission_id = Some(adm);
                }
                let state = {
                    let mut st = self.state.write().await;
                    let resolved = st.resolve_direct_id(&intent.conversation_id);
                    if let Some(chat) = st.direct_chats.get_mut(&resolved) {
                        reconcile_direct_turn(chat, &[], Some(&receipt), unix_now()).state
                    } else {
                        AuthoritativeTurnState::Idle
                    }
                };
                self.update_intent_from_receipt(intent, &receipt).await?;
                self.emit_state().await;
                if let AuthoritativeTurnState::Failed { reason, .. } = state {
                    return Err(CoreError::InvalidCommand(reason));
                }
                Ok(())
            }
            None => {
                {
                    let mut st = self.state.write().await;
                    let resolved = st.resolve_direct_id(&intent.conversation_id);
                    if let Some(chat) = st.direct_chats.get_mut(&resolved) {
                        chat.running = false;
                    }
                }
                intent.payload.status = OutboundIntentStatus::Submitting;
                intent.payload.failure_reason =
                    Some("prompt.submit timed out; outcome is uncertain".to_string());
                intent.payload.failure_retryable = Some(false);
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                self.emit_state().await;
                Err(CoreError::Hermes(homies_hermes::HermesError::Timeout))
            }
        }
    }

    async fn sync_intents_for_receipt(
        &self,
        conv_id: &str,
        receipt: &PromptReceipt,
    ) -> CoreResult<()> {
        let matching: Vec<OutboundIntent> = self
            .state
            .read()
            .await
            .open_intents
            .values()
            .filter(|i| {
                i.kind == OutboundIntentKind::DirectSend
                    && (receipt.admission_id.is_some()
                        && i.payload.admission_id == receipt.admission_id
                        || i.conversation_id == conv_id
                            && receipt.submission_id.as_deref() == Some(i.payload.wire_id.as_str()))
            })
            .cloned()
            .collect();
        for mut intent in matching {
            self.update_intent_from_receipt(&mut intent, receipt)
                .await?;
        }
        Ok(())
    }

    async fn update_intent_from_receipt(
        &self,
        intent: &mut OutboundIntent,
        receipt: &PromptReceipt,
    ) -> CoreResult<()> {
        match receipt.outcome {
            PromptOutcome::Queued => intent.payload.status = OutboundIntentStatus::Queued,
            PromptOutcome::Running => intent.payload.status = OutboundIntentStatus::Admitted,
            PromptOutcome::Completed => intent.payload.status = OutboundIntentStatus::Completed,
            PromptOutcome::Interrupted => intent.payload.status = OutboundIntentStatus::Cancelled,
            PromptOutcome::Failed => {
                if receipt.is_partial_failure() {
                    intent.payload.status = OutboundIntentStatus::FailedPartial;
                    intent.payload.partial_side_effects = true;
                    intent.payload.failure_retryable = Some(false);
                } else {
                    intent.payload.status = OutboundIntentStatus::FailedUnprocessed;
                    intent.payload.failure_retryable = receipt.failure_retryable;
                }
                intent.payload.failure_reason = receipt.failure_reason.clone();
            }
            PromptOutcome::Other(_) => {}
        }
        intent.updated_at = now_secs();
        self.persist_intent(intent).await
    }
}

/// Insert or update an in-progress tool call on a streaming turn.
pub(crate) fn upsert_tool_call(
    tool_events: &mut Vec<ToolEventView>,
    call_id: &str,
    name: &str,
    arguments: Value,
) {
    if let Some(ex) = tool_events
        .iter_mut()
        .find(|t| !call_id.is_empty() && t.call_id == call_id)
    {
        ex.name = name.to_string();
        ex.arguments = arguments;
    } else {
        tool_events.push(ToolEventView {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments,
            output: None,
            is_error: false,
            completed: false,
        });
    }
}

/// Insert or complete a tool result on a streaming turn.
pub(crate) fn upsert_tool_result(
    tool_events: &mut Vec<ToolEventView>,
    call_id: &str,
    name: &str,
    output: Value,
    is_error: bool,
) {
    if let Some(ex) = tool_events
        .iter_mut()
        .find(|t| !call_id.is_empty() && t.call_id == call_id)
    {
        ex.output = Some(output);
        ex.is_error = is_error;
        ex.completed = true;
    } else {
        tool_events.push(ToolEventView {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments: json!({}),
            output: Some(output),
            is_error,
            completed: true,
        });
    }
}
