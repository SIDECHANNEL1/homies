//! Reconcile ambiguous submissions without resubmitting the prompt.

use super::*;

impl HomiesEngine {
    /// Reconcile a `prompt.submit` timeout via `prompt.receipt` and idle `session.resume`.
    pub(crate) async fn handle_submit_timeout(
        &self,
        target: &DirectTarget,
        ws: &GatewayConnection,
        intent: &mut OutboundIntent,
    ) -> CoreResult<()> {
        let (base, superseded) = {
            let st = self.state.read().await;
            let resolved = st.resolve_direct_id(&intent.conversation_id);
            let Some(chat) = st.direct_chats.get(&resolved) else {
                return Ok(());
            };
            (
                ChatBaseline::capture(&st, chat, ws),
                has_newer_turn(&st, &resolved, chat, intent),
            )
        };
        let lookup_id = real_intent_adm(intent).unwrap_or_else(|| intent.payload.wire_id.clone());
        let receipt_res = if ws.is_session_authority() {
            ws.prompt_receipt(&lookup_id, true).await
        } else {
            Err(HermesError::RpcError {
                code: -32601,
                message: "prompt.receipt requires session authority".to_string(),
            })
        };
        match classify_receipt(receipt_res) {
            ReceiptLookup::Found(mut r) => {
                if r.admission_id.as_deref() == Some(intent.payload.wire_id.as_str()) {
                    r.admission_id = None;
                }
                let (ok, adopt_sid) = {
                    let st = self.state.read().await;
                    let resolved = st.resolve_direct_id(&intent.conversation_id);
                    check_receipt(
                        &r,
                        &st,
                        &resolved,
                        None,
                        real_intent_adm(intent).as_deref(),
                        Some(intent),
                    )
                };
                if !ok {
                    return self.keep_timeout_pending(intent, &base, superseded).await;
                }
                if let Some(sid) = adopt_sid.as_deref().filter(|_| !superseded) {
                    intent.conversation_id = self
                        .adopt_admission_session(&target.conversation_id, &target.gateway_id, sid)
                        .await?;
                }
                if let Some(adm) = r.admission_id.clone() {
                    intent.payload.admission_id = Some(adm);
                }
                let state = {
                    let mut st = self.state.write().await;
                    let resolved = st.resolve_direct_id(&intent.conversation_id);
                    let newer = st
                        .direct_chats
                        .get(&resolved)
                        .is_none_or(|c| has_newer_turn(&st, &resolved, c, intent));
                    match st.direct_chats.get_mut(&resolved) {
                        Some(c)
                            if !superseded
                                && !newer
                                && (c.session_id == base.session_id || adopt_sid.is_some())
                                && c.profile == base.profile
                                && !chat_advanced(c, &base)
                                && !r
                                    .execution_generation
                                    .is_some_and(|g| g < c.execution_generation) =>
                        {
                            reconcile_direct_turn(c, &[], Some(&r), unix_now()).state
                        }
                        _ => AuthoritativeTurnState::Idle,
                    }
                };
                self.update_intent_from_receipt(intent, &r).await?;
                self.emit_state().await;
                if let AuthoritativeTurnState::Failed { reason, .. } = state {
                    return Err(CoreError::InvalidCommand(reason));
                }
                Ok(())
            }
            ReceiptLookup::TransportError => {
                self.keep_timeout_pending(intent, &base, superseded).await
            }
            ReceiptLookup::Unavailable(unsupported) => {
                if superseded || (!unsupported && prev_adm_blocks(ws, &base, &lookup_id).await) {
                    return self.keep_timeout_pending(intent, &base, superseded).await;
                }
                let conv = intent.conversation_id.clone();
                match self
                    .reconcile_chat_inner(&conv, ws, Some(intent), Some(base))
                    .await
                {
                    Ok(AuthoritativeTurnState::Failed { reason, .. }) => {
                        Err(CoreError::InvalidCommand(reason))
                    }
                    Ok(_) => Ok(()),
                    Err(err) => Err(err),
                }
            }
        }
    }

    pub(super) async fn keep_timeout_pending(
        &self,
        intent: &mut OutboundIntent,
        base: &ChatBaseline,
        superseded: bool,
    ) -> CoreResult<()> {
        let real_adm = real_intent_adm(intent);
        if !superseded {
            let mut st = self.state.write().await;
            let resolved = st.resolve_direct_id(&intent.conversation_id);
            let ok = st.direct_chats.get(&resolved).is_some_and(|c| {
                c.session_id == base.session_id
                    && c.profile == base.profile
                    && !chat_advanced(c, base)
                    && !has_newer_turn(&st, &resolved, c, intent)
            });
            if ok {
                if let Some(chat) = st.direct_chats.get_mut(&resolved) {
                    chat.running = true;
                    if chat.replay_epoch.is_none() {
                        chat.replay_epoch = base.expected_epoch.clone();
                    }
                    if chat.active_admission_id.is_none() {
                        chat.active_admission_id = real_adm.clone();
                    }
                }
            }
        }
        if real_adm.is_none() {
            intent.payload.admission_id = None;
            intent.payload.status = OutboundIntentStatus::Submitting;
        }
        intent.updated_at = now_secs();
        self.persist_intent(intent).await?;
        self.emit_state().await;
        Ok(())
    }

    pub(super) async fn sync_intents_for_receipt(
        &self,
        conv_id: &str,
        r: &PromptReceipt,
    ) -> CoreResult<()> {
        let matching: Vec<OutboundIntent> = {
            let st = self.state.read().await;
            let resolved = st.resolve_direct_id(conv_id);
            st.open_intents
                .values()
                .filter(|i| {
                    i.kind == OutboundIntentKind::DirectSend
                        && st.resolve_direct_id(&i.conversation_id) == resolved
                        && ((r.admission_id.is_some() && i.payload.admission_id == r.admission_id)
                            || r.submission_id.as_deref() == Some(i.payload.wire_id.as_str()))
                })
                .cloned()
                .collect()
        };
        for mut intent in matching {
            self.update_intent_from_receipt(&mut intent, r).await?;
        }
        Ok(())
    }

    async fn update_intent_from_receipt(
        &self,
        intent: &mut OutboundIntent,
        r: &PromptReceipt,
    ) -> CoreResult<()> {
        if let Some(adm) = r
            .admission_id
            .as_ref()
            .filter(|a| *a != &intent.payload.wire_id)
        {
            intent.payload.admission_id = Some(adm.clone());
        }
        match r.outcome {
            PromptOutcome::Queued => intent.payload.status = OutboundIntentStatus::Queued,
            PromptOutcome::Running => intent.payload.status = OutboundIntentStatus::Admitted,
            PromptOutcome::Completed => intent.payload.status = OutboundIntentStatus::Completed,
            PromptOutcome::Interrupted => intent.payload.status = OutboundIntentStatus::Cancelled,
            PromptOutcome::Failed => set_intent_failed(
                intent,
                r.failure_reason.clone(),
                r.failure_retryable,
                r.is_partial_failure(),
            ),
            PromptOutcome::Other(_) => {}
        }
        intent.updated_at = now_secs();
        self.persist_intent(intent).await
    }
}

pub(super) async fn lookup_reconcile_receipt(
    ws: &GatewayConnection,
    real_adm: Option<&str>,
    intent: Option<&OutboundIntent>,
) -> ReceiptLookup {
    let wire = intent.map(|i| i.payload.wire_id.as_str());
    let Some(id) = real_adm.or(wire) else {
        return ReceiptLookup::Unavailable(false);
    };
    let first = classify_receipt(ws.prompt_receipt(id, true).await);
    match (&first, real_adm, wire) {
        (ReceiptLookup::Unavailable(false), Some(a), Some(w))
            if a != w && intent.and_then(real_intent_adm).is_none() =>
        {
            classify_receipt(ws.prompt_receipt(w, true).await)
        }
        _ => first,
    }
}

async fn prev_adm_blocks(ws: &GatewayConnection, base: &ChatBaseline, lookup_id: &str) -> bool {
    let Some(prev) = base.admission_id.as_deref().filter(|a| *a != lookup_id) else {
        return false;
    };
    match classify_receipt(ws.prompt_receipt(prev, true).await) {
        ReceiptLookup::Found(r) => !r.is_terminal(),
        ReceiptLookup::TransportError => true,
        ReceiptLookup::Unavailable(_) => false,
    }
}

fn classify_receipt(res: homies_hermes::Result<PromptReceipt>) -> ReceiptLookup {
    match res {
        Ok(r) => match &r.outcome {
            PromptOutcome::Other(raw) => {
                let s = raw.trim().to_ascii_lowercase();
                let empty = s.is_empty()
                    && r.admission_id.is_none()
                    && r.status.is_none()
                    && r.user_row_id.is_none()
                    && r.assistant_row_id.is_none();
                let tag = "not_found|not found|missing|unknown|none|expired|evicted|unavailable"
                    .split('|')
                    .any(|p| p == s);
                if empty || tag {
                    ReceiptLookup::Unavailable(false)
                } else {
                    ReceiptLookup::Found(Box::new(r))
                }
            }
            _ => ReceiptLookup::Found(Box::new(r)),
        },
        Err(HermesError::RpcError { code: -32601, .. }) => ReceiptLookup::Unavailable(true),
        Err(HermesError::RpcError {
            code: 404 | -32004, ..
        }) => ReceiptLookup::Unavailable(false),
        Err(_) => ReceiptLookup::TransportError,
    }
}
