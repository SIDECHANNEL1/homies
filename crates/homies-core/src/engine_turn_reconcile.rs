//! Engine-level session resume, replay, and `prompt.receipt` reconciliation helpers.

use homies_hermes::{GatewayConnection, GatewayEvent, HermesError, PromptOutcome, PromptReceipt};
use serde_json::{json, Value};

use crate::dto_views::{ToolEventView, UnifiedMessage};
use crate::engine::HomiesEngine;
use crate::engine_history::{apply_resume_snapshot, DirectTarget};
use crate::engine_messaging::now_secs;
use crate::error::{CoreError, CoreResult};
use crate::history_parse::{parse_history_rows, row_message_id};
use crate::instance_identity::same_backend;
use crate::message_merge::{is_provisional, mark_submission_sent, upsert_message, STATUS_PENDING};
use crate::state::{AppState, DirectChatRecord};
use crate::store_intents::{OutboundIntent, OutboundIntentKind, OutboundIntentStatus};
use crate::turn_complete::{failure_reason, seal_open_turn, unix_now, TURN_ERROR_KIND};
use crate::turn_reconcile::{parse_replay_events, reconcile_direct_turn, AuthoritativeTurnState};

#[path = "turn_recovery_gateway.rs"]
mod gateway;
#[path = "turn_recovery_pending.rs"]
mod pending;
#[path = "turn_recovery.rs"]
mod recovery;
#[path = "turn_recovery_scope.rs"]
mod scope;
#[path = "turn_timeout.rs"]
mod timeout;
pub(crate) use gateway::{upsert_tool_call, upsert_tool_result};
use pending::*;
use recovery::*;
use scope::*;
use timeout::*;
enum ReceiptLookup {
    Found(Box<PromptReceipt>),
    Unavailable(bool),
    TransportError,
}

impl HomiesEngine {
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
            let (adm, intent) =
                select_reconcile_target(&st, &resolved, chat, timeout_intent.as_deref());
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
        let epoch = snap_str(&snap, "replay_epoch")
            .or_else(|| ws.ready_payload().replay_epoch.clone())
            .filter(|s| !s.trim().is_empty());
        let same_epoch =
            matches!((&base.expected_epoch, &epoch), (Some(a), Some(b)) if !a.is_empty() && a == b);
        let epoch_changed = epochs_known_differ(base.baseline_epoch.as_deref(), epoch.as_deref());
        let resume_run = snap_field(&snap, "running").and_then(Value::as_bool);
        if is_timeout && (!same_epoch || resume_run != Some(false)) {
            if let Some(i) = timeout_intent.as_deref_mut() {
                self.keep_timeout_pending(i, &base, false).await?;
            }
            return Ok(AuthoritativeTurnState::Running {
                admission_id: real_adm,
            });
        }

        let (pre_ok, pre_usable) = {
            let st = self.state.read().await;
            let resolved = st.resolve_direct_id(conv_id);
            let snap_msgs = parse_snap_messages(&resolved, &snap);
            let ok = st.direct_chats.get(&resolved).is_some_and(|c| {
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
                    && (epoch_changed
                        || !is_stale_snapshot(&snap, c.execution_generation, c.last_event_seq))
            });
            let usable = st.direct_chats.get(&resolved).is_some_and(|c| {
                has_usable_snap_messages(
                    &snap_msgs,
                    active_intent.as_ref(),
                    real_adm.as_deref(),
                    &replied_user_ids(c),
                )
            });
            (ok, usable)
        };
        if is_timeout && !pre_ok {
            if let Some(i) = timeout_intent.as_deref_mut() {
                self.keep_timeout_pending(i, &base, false).await?;
            }
            return Ok(AuthoritativeTurnState::Running {
                admission_id: real_adm,
            });
        }

        let want_replay = !epoch_changed && pre_ok && (!is_timeout || !pre_usable);
        let mut events_since_failed = false;
        let replayed = if want_replay {
            match ws
                .session_events_since(&live_sid, base.last_seq, base.profile.as_deref())
                .await
            {
                Ok(v) => parse_replay_events(&v),
                Err(_) => {
                    events_since_failed = true;
                    Vec::new()
                }
            }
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
                        if r.submission_id.is_none()
                            && active_intent.as_ref().is_some_and(|i| {
                                r.admission_id.is_some() && real_intent_adm(i) == r.admission_id
                            })
                        {
                            r.submission_id = wire.map(str::to_string);
                        }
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
            ) && (epoch_changed
                || !is_stale_snapshot(&snap, chk.execution_generation, chk.last_event_seq));
            let superseded = active_intent.as_ref().is_some_and(|i| {
                (is_timeout || !intent_owns_chat_adm(i, chk))
                    && has_newer_turn(&st, &resolved_id, chk, i)
            });
            let snap_msgs = parse_snap_messages(&resolved_id, &snap);
            let usable_snap = has_usable_snap_messages(
                &snap_msgs,
                active_intent.as_ref(),
                real_adm.as_deref(),
                &replied_user_ids(chk),
            );
            if chk.session_id != base.session_id
                || chk.profile != base.profile
                || chat_advanced(chk, &base)
                || superseded
                || (is_timeout && (!snap_ok || !seq_fresh))
            {
                rejected = true;
                current_chat_state(chk)
            } else if valid_receipt.is_none()
                && unreceipted_guard_blocks(&UnreceiptedCheck {
                    chat: chk,
                    snap_msgs: &snap_msgs,
                    replayed: &replayed,
                    intent: active_intent.as_ref(),
                    real_adm: real_adm.as_deref(),
                    events_since_failed,
                    usable_snap,
                    snap_ok,
                    resume_idle: resume_run == Some(false),
                })
            {
                current_open_state(chk, active_intent.as_ref())
            } else {
                let other_wires: Vec<String> = st
                    .open_intents
                    .values()
                    .filter(|o| {
                        is_active_send_intent(o)
                            && st.resolve_direct_id(&o.conversation_id) == resolved_id
                            && active_intent
                                .as_ref()
                                .is_none_or(|i| o.intent_id != i.intent_id)
                            && valid_receipt
                                .as_ref()
                                .is_none_or(|r| !receipt_matches_intent(r, o))
                    })
                    .map(|o| o.payload.wire_id.clone())
                    .collect();
                let target_wire = valid_receipt
                    .as_ref()
                    .and_then(|r| r.submission_id.clone())
                    .or_else(|| active_intent.as_ref().map(|i| i.payload.wire_id.clone()));
                let chat = st.direct_chats.get_mut(&resolved_id).expect("checked");
                let preserved = detach_other_pending_users(
                    &mut chat.messages,
                    target_wire.as_deref(),
                    &other_wires,
                    &snap_msgs,
                );
                let replied = replied_user_ids(chat);
                if snap_ok {
                    chat.runtime_session_id = Some(live_sid);
                    if !events_since_failed {
                        chat.needs_resubscribe = false;
                    }
                    if let Some(gv) = snap_i64(&snap, "execution_generation") {
                        if epoch_changed || gv >= chat.execution_generation {
                            chat.execution_generation = gv;
                        }
                    }
                    if epoch_changed {
                        chat.last_event_seq = snap_seq.unwrap_or(0);
                    }
                    if let Some(ep) = epoch {
                        chat.replay_epoch = Some(ep);
                    }
                }
                let matched_useq = target_wire.as_deref().and_then(|w| {
                    snap_msgs
                        .iter()
                        .chain(chat.messages.iter())
                        .find(|m| {
                            m.role == "user"
                                && !is_provisional(m)
                                && (m.submission_id.as_deref() == Some(w)
                                    || m.client_id.as_deref() == Some(w))
                        })
                        .map(|m| m.seq)
                        .filter(|s| *s > 0)
                });
                let exp_adm = valid_receipt
                    .as_ref()
                    .and_then(|r| r.admission_id.as_deref())
                    .or(real_adm.as_deref());
                let evs = if snap_ok {
                    trim_prior_turn_replay(&replayed, exp_adm, target_wire.as_deref(), matched_useq)
                } else {
                    &[]
                };
                let mut res = reconcile_direct_turn(chat, evs, valid_receipt.as_ref(), unix_now());
                if snap_ok && !events_since_failed && !epoch_changed {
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
                    let scope = IdleTurnScope {
                        had_events: !evs.is_empty(),
                        had_adm: real_adm.is_some(),
                        intent: active_intent.as_ref(),
                        real_adm: real_adm.as_deref(),
                        replied_ids: &replied,
                    };
                    if let Some(done) = recover_idle_turn(chat, &snap, &scope, unix_now()) {
                        if matches!(done, AuthoritativeTurnState::Completed { .. }) {
                            confirm_pending_row(chat, active_intent.as_ref());
                        }
                        res.state = done;
                        completed_no_receipt = true;
                    } else {
                        res.state = AuthoritativeTurnState::Idle;
                        settled_empty = true;
                    }
                } else if snap_ok && (epoch_changed || res.state.is_terminal()) {
                    let has_auth = valid_receipt.is_some()
                        || res.state.is_terminal()
                        || res.state.is_open()
                        || active_intent.is_some();
                    let min_g = if epoch_changed {
                        valid_receipt
                            .as_ref()
                            .and_then(|r| r.execution_generation)
                            .unwrap_or(0)
                    } else {
                        chat.execution_generation
                    };
                    let min_s = if epoch_changed {
                        0
                    } else {
                        chat.last_event_seq
                    };
                    apply_snapshot_guarded(chat, &snap, has_auth, min_g, min_s);
                    if res.state.is_terminal() && valid_receipt.is_none() {
                        if matches!(res.state, AuthoritativeTurnState::Completed { .. }) {
                            confirm_pending_row(chat, active_intent.as_ref());
                        }
                        completed_no_receipt = true;
                    }
                }
                let had_later = !preserved.is_empty();
                restore_pending_users(chat, preserved);
                if res.state.is_terminal() || settled_empty {
                    let next_adm = next_remaining_intent_adm(
                        &st,
                        &resolved_id,
                        active_intent.as_ref(),
                        completed_no_receipt,
                        valid_receipt.as_ref(),
                    );
                    if let Some(c) = st.direct_chats.get_mut(&resolved_id) {
                        if let Some(rem_adm) = next_adm {
                            c.running = true;
                            c.active_admission_id = rem_adm;
                        } else if had_later {
                            c.running = true;
                        }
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
