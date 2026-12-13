//! Engine-level session resume, replay, and `prompt.receipt` reconciliation helpers.

use homies_hermes::{GatewayConnection, HermesError, PromptOutcome, PromptReceipt};
use serde_json::{json, Value};

use crate::dto_views::ToolEventView;
use crate::engine::HomiesEngine;
use crate::engine_history::{apply_resume_snapshot, DirectTarget};
use crate::engine_messaging::now_secs;
use crate::error::{CoreError, CoreResult};
use crate::history_parse::row_message_id;
use crate::instance_identity::same_backend;
use crate::message_merge::mark_submission_sent;
use crate::state::{AppState, DirectChatRecord};
use crate::store_intents::{OutboundIntent, OutboundIntentKind, OutboundIntentStatus};
use crate::turn_complete::{seal_open_turn, unix_now, TURN_ERROR_KIND};
use crate::turn_reconcile::{parse_replay_events, reconcile_direct_turn, AuthoritativeTurnState};

#[path = "turn_recovery.rs"]
mod recovery;
#[path = "turn_recovery_scope.rs"]
mod scope;
#[path = "turn_timeout.rs"]
mod timeout;
use recovery::*;
use scope::*;
use timeout::*;
enum ReceiptLookup {
    Found(Box<PromptReceipt>),
    Unavailable(bool),
    TransportError,
}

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
            let open: Vec<(String, Option<String>)> = st
                .open_intents
                .values()
                .filter(|i| {
                    is_active_send_intent(i)
                        && i.payload.gateway_id.as_deref().is_some_and(|gid| {
                            gid == gateway_id || same_backend(&st.gateways, gid, gateway_id)
                        })
                })
                .map(|i| (st.resolve_direct_id(&i.conversation_id), real_intent_adm(i)))
                .collect();
            for (cid, adm) in &open {
                if let (Some(adm_id), Some(chat)) = (adm, st.direct_chats.get_mut(cid)) {
                    if chat.active_admission_id.is_none() {
                        chat.active_admission_id = Some(adm_id.clone());
                    }
                }
            }
            let mut ids: Vec<String> = st
                .direct_chats
                .values()
                .filter(|c| {
                    same_backend(&st.gateways, &c.gateway_id, gateway_id)
                        && (c.needs_resubscribe || c.running || c.active_admission_id.is_some())
                })
                .map(|c| c.conversation_id.clone())
                .collect();
            for (cid, _) in open {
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
        self.reconcile_chat_inner(conv_id, ws, None, None).await
    }

    async fn reconcile_chat_inner(
        &self,
        conv_id: &str,
        ws: &GatewayConnection,
        mut timeout_intent: Option<&mut OutboundIntent>,
        pre_base: Option<ChatBaseline>,
    ) -> CoreResult<AuthoritativeTurnState> {
        let is_timeout = timeout_intent.is_some();
        let (base, real_adm, active_intent) = {
            let st = self.state.read().await;
            let resolved = st.resolve_direct_id(conv_id);
            let Some(chat) = st.direct_chats.get(&resolved) else {
                return Ok(AuthoritativeTurnState::Idle);
            };
            let intent = match timeout_intent.as_deref() {
                Some(i) => Some(i.clone()),
                None => latest_active_intent(&st, &resolved, chat),
            };
            let adm = chat
                .active_admission_id
                .clone()
                .filter(|a| intent.as_ref().is_none_or(|i| a != &i.payload.wire_id))
                .or_else(|| intent.as_ref().and_then(real_intent_adm));
            let base = pre_base.unwrap_or_else(|| ChatBaseline::capture(&st, chat, ws));
            (base, adm, intent)
        };

        let snap = match ws
            .session_resume(&base.session_id, base.profile.as_deref())
            .await
        {
            Ok(s) => s,
            Err(_) if is_timeout => {
                if let Some(i) = timeout_intent.as_deref_mut() {
                    self.keep_timeout_pending(i, &base, false).await?;
                }
                return Ok(AuthoritativeTurnState::Running {
                    admission_id: real_adm,
                });
            }
            Err(err) => return Err(err.into()),
        };

        let live_sid = snap_str(&snap, "session_id")
            .or_else(|| snap_str(&snap, "id"))
            .unwrap_or_else(|| base.session_id.clone());
        let epoch =
            snap_str(&snap, "replay_epoch").or_else(|| ws.ready_payload().replay_epoch.clone());
        let same_epoch =
            matches!((&base.expected_epoch, &epoch), (Some(a), Some(b)) if !a.is_empty() && a == b);
        let epoch_matches = match (&base.expected_epoch, &epoch) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        };
        let resume_run = snap_field(&snap, "running").and_then(Value::as_bool);
        if is_timeout && (!same_epoch || resume_run != Some(false)) {
            if let Some(i) = timeout_intent.as_deref_mut() {
                self.keep_timeout_pending(i, &base, false).await?;
            }
            return Ok(AuthoritativeTurnState::Running {
                admission_id: real_adm,
            });
        }

        let pre_ok = {
            let st = self.state.read().await;
            let resolved = st.resolve_direct_id(conv_id);
            st.direct_chats.get(&resolved).is_some_and(|c| {
                c.session_id == base.session_id
                    && c.profile == base.profile
                    && !chat_advanced(c, &base)
                    && active_intent
                        .as_ref()
                        .is_none_or(|i| !is_timeout || !has_newer_turn(&st, &resolved, c, i))
                    && snapshot_matches_chat(
                        &snap,
                        &st,
                        &resolved,
                        c,
                        base.gw_profile.as_deref(),
                        same_epoch,
                    )
                    && (!epoch_matches
                        || !is_stale_snapshot(&snap, c.execution_generation, c.last_event_seq))
            })
        };
        if is_timeout && !pre_ok {
            if let Some(i) = timeout_intent.as_deref_mut() {
                self.keep_timeout_pending(i, &base, false).await?;
            }
            return Ok(AuthoritativeTurnState::Running {
                admission_id: real_adm,
            });
        }

        let want_replay =
            epoch_matches && pre_ok && (!is_timeout || snap.get("messages").is_none());
        let replayed = if want_replay {
            ws.session_events_since(&live_sid, base.last_seq, base.profile.as_deref())
                .await
                .ok()
                .map(|v| parse_replay_events(&v))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let lookup = if is_timeout {
            ReceiptLookup::Unavailable(false)
        } else {
            lookup_reconcile_receipt(ws, real_adm.as_deref(), active_intent.as_ref()).await
        };

        let mut valid_receipt = None;
        let mut receipt_unavail = false;
        let mut completed_no_receipt = false;
        let mut settled_empty = false;
        let mut rejected = false;
        let resolved_id;
        let state = {
            let mut st = self.state.write().await;
            resolved_id = st.resolve_direct_id(conv_id);
            let wire = active_intent.as_ref().map(|i| i.payload.wire_id.as_str());
            match lookup {
                ReceiptLookup::Found(mut r) => {
                    if wire.is_some_and(|w| r.admission_id.as_deref() == Some(w)) {
                        r.admission_id = None;
                    }
                    if check_receipt(
                        &r,
                        &st,
                        &resolved_id,
                        Some(&live_sid),
                        real_adm.as_deref(),
                        active_intent.as_ref(),
                    )
                    .0
                    {
                        valid_receipt = Some(*r);
                    }
                }
                ReceiptLookup::Unavailable(_) => receipt_unavail = true,
                ReceiptLookup::TransportError => {}
            }
            let Some(chk) = st.direct_chats.get(&resolved_id) else {
                return Ok(AuthoritativeTurnState::Idle);
            };
            let snap_seq = resume_seq(&snap);
            let seq_fresh = snap_seq.is_some() || chk.last_event_seq == base.last_seq;
            let snap_ok = snapshot_matches_chat(
                &snap,
                &st,
                &resolved_id,
                chk,
                base.gw_profile.as_deref(),
                same_epoch,
            ) && (!epoch_matches
                || !is_stale_snapshot(&snap, chk.execution_generation, chk.last_event_seq));
            if chk.session_id != base.session_id
                || chk.profile != base.profile
                || chat_advanced(chk, &base)
                || active_intent
                    .as_ref()
                    .is_some_and(|i| has_newer_turn(&st, &resolved_id, chk, i))
                || (is_timeout && (!snap_ok || !seq_fresh))
            {
                rejected = true;
                current_chat_state(chk)
            } else {
                let chat = st.direct_chats.get_mut(&resolved_id).expect("checked");
                if snap_ok {
                    chat.runtime_session_id = Some(live_sid);
                    chat.needs_resubscribe = false;
                    if let Some(gv) = snap_i64(&snap, "execution_generation") {
                        if !epoch_matches || gv >= chat.execution_generation {
                            chat.execution_generation = gv;
                        }
                    }
                    if let Some(ep) = epoch {
                        chat.replay_epoch = Some(ep);
                    }
                }
                let evs = if snap_ok { replayed.as_slice() } else { &[] };
                let mut res = reconcile_direct_turn(chat, evs, valid_receipt.as_ref(), unix_now());
                if snap_ok {
                    if let Some(seq) = snap_seq {
                        chat.last_event_seq = chat.last_event_seq.max(seq);
                    }
                }
                let was_open = chat.running
                    || chat.active_admission_id.is_some()
                    || active_intent.is_some()
                    || has_open_buffers(chat);
                if valid_receipt.is_none()
                    && receipt_unavail
                    && same_epoch
                    && snap_ok
                    && seq_fresh
                    && chat.last_event_seq <= snap_seq.unwrap_or(base.last_seq)
                    && resume_run == Some(false)
                    && !res.state.is_terminal()
                    && was_open
                {
                    let had_adm = real_adm.is_some() || chat.active_admission_id.is_some();
                    if let Some(done) =
                        recover_idle_turn(chat, &snap, !evs.is_empty(), had_adm, unix_now())
                    {
                        confirm_pending_row(chat, active_intent.as_ref());
                        res.state = done;
                        completed_no_receipt = true;
                    } else {
                        res.state = AuthoritativeTurnState::Idle;
                        settled_empty = true;
                    }
                } else if snap_ok && (!epoch_matches || res.state.is_terminal()) {
                    let has_auth = valid_receipt.is_some()
                        || res.state.is_terminal()
                        || res.state.is_open()
                        || active_intent.is_some();
                    let min_g = if epoch_matches {
                        chat.execution_generation
                    } else {
                        valid_receipt
                            .as_ref()
                            .and_then(|r| r.execution_generation)
                            .unwrap_or(0)
                    };
                    let min_s = if epoch_matches {
                        chat.last_event_seq
                    } else {
                        0
                    };
                    apply_snapshot_guarded(chat, &snap, has_auth, min_g, min_s);
                    if res.state.is_terminal() && valid_receipt.is_none() {
                        if matches!(res.state, AuthoritativeTurnState::Completed { .. }) {
                            confirm_pending_row(chat, active_intent.as_ref());
                        }
                        completed_no_receipt = true;
                    }
                }
                res.state
            }
        };

        if let Some(intent) = timeout_intent {
            if rejected || (!completed_no_receipt && !settled_empty) {
                self.keep_timeout_pending(intent, &base, false).await?;
            } else {
                if settled_empty && real_intent_adm(intent).is_none() {
                    intent.payload.admission_id = None;
                    intent.payload.status = OutboundIntentStatus::Submitting;
                    intent.updated_at = now_secs();
                } else if completed_no_receipt {
                    apply_terminal_to_intent(intent, &state);
                }
                self.persist_intent(intent).await?;
                self.emit_state().await;
            }
            return Ok(state);
        }
        if !rejected {
            if let Some(ref r) = valid_receipt {
                self.sync_intents_for_receipt(&resolved_id, r).await?;
            } else if completed_no_receipt {
                if let Some(mut intent) = active_intent {
                    apply_terminal_to_intent(&mut intent, &state);
                    self.persist_intent(&intent).await?;
                }
            }
        }
        Ok(state)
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
