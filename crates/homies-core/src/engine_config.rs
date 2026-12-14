//! Per-session model and reasoning effort synchronization for 1:1 Hermes chats.

use homies_security::{unwrap_master_key, wrap_master_key};
use serde_json::Value;

use crate::dto_commands::CoreEvent;
use crate::engine::HomiesEngine;
use crate::engine_messaging::now_secs;
use crate::error::{CoreError, CoreResult};
use crate::state::HostedRoomOwner;
use crate::store::ConversationPref;
use crate::store_intents::{OutboundIntent, OutboundIntentStatus};

pub(crate) fn norm_opt(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Persona fields of one `UpdateProfilePersona` command.
pub(crate) struct PersonaEdit {
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub soul: Option<String>,
    pub title: Option<String>,
    pub avatar_data_url: Option<String>,
    pub clear_avatar: bool,
}

impl HomiesEngine {
    pub(crate) async fn update_profile_persona(
        &self,
        gateway_id: &str,
        profile: &str,
        edit: PersonaEdit,
    ) -> CoreResult<()> {
        let ws = self.clone_ws(gateway_id).await?;
        let edit_avatar = edit.clear_avatar || edit.avatar_data_url.is_some();
        if edit_avatar {
            ws.profiles_set_asset(profile, edit.avatar_data_url.as_deref(), edit.clear_avatar)
                .await?;
        }
        let has_profile_fields = edit.display_name.is_some()
            || edit.description.is_some()
            || edit.soul.is_some()
            || edit.title.is_some();
        if has_profile_fields || !edit_avatar {
            let configured = ws
                .profiles_configure(
                    profile,
                    edit.display_name.as_deref(),
                    edit.description.as_deref(),
                    edit.soul.as_deref(),
                    edit.title.as_deref(),
                )
                .await;
            if edit_avatar && configured.is_err() {
                // The gateway already applied the avatar even if it rejected the persona edit.
                self.sync_one_gateway(gateway_id).await?;
                self.emit_state().await;
            }
            configured?;
        }
        self.sync_one_gateway(gateway_id).await
    }

    pub(crate) async fn handle_set_passcode(&self, passcode: &str) -> CoreResult<()> {
        let wrap = wrap_master_key(&self.master_key, passcode)?;
        self.store
            .lock()
            .expect("store lock")
            .save_passcode_wrap(&wrap)?;
        *self.passcode_wrap.lock().expect("passcode lock") = Some(wrap);
        Ok(())
    }

    pub(crate) async fn handle_lock_app(&self) -> CoreResult<()> {
        self.state.write().await.locked = true;
        Ok(())
    }

    pub(crate) async fn handle_unlock_with_passcode(&self, passcode: &str) -> CoreResult<()> {
        let wrap_opt = self.passcode_wrap.lock().expect("passcode lock").clone();
        if let Some(wrap) = wrap_opt {
            let derived = unwrap_master_key(&wrap, passcode)?;
            if derived != self.master_key {
                return Err(CoreError::InvalidCommand("Incorrect passcode".to_string()));
            }
        }
        self.state.write().await.locked = false;
        Ok(())
    }
    pub(crate) async fn set_session_config(
        &self,
        conversation_id: &str,
        model: Option<&str>,
        provider: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> CoreResult<()> {
        if conversation_id.starts_with("room:") {
            return Err(CoreError::InvalidCommand(
                "Multi-gateway rooms use per-member gateway profiles rather than a single model override.".into(),
            ));
        }

        let target = self.direct_target(conversation_id).await?;
        let conversation_id = target.conversation_id.as_str();
        let profile = target.profile.clone();
        let ws = self.clone_ws(&target.gateway_id).await?;
        let target_sid = if let Some(rt) = target.runtime_session_id.clone() {
            rt
        } else {
            let snap = ws
                .session_resume(&target.session_id, profile.as_deref())
                .await?;
            let live = snap
                .get("session_id")
                .or_else(|| snap.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&target.session_id)
                .to_string();
            if let Some(chat) = self
                .state
                .write()
                .await
                .direct_chats
                .get_mut(conversation_id)
            {
                chat.runtime_session_id = Some(live.clone());
                chat.needs_resubscribe = false;
            }
            live
        };

        let clean_model = norm_opt(model);
        let clean_provider = norm_opt(provider);
        if let Some(ref m) = clean_model {
            let wire_val = match clean_provider.as_deref() {
                Some(p) => format!("{p}:{m}"),
                None => m.clone(),
            };
            let _ = ws
                .config_set(Some(&target_sid), "model", &wire_val, profile.as_deref())
                .await?;
        }

        if let Some(raw_effort) = reasoning_effort {
            let trimmed = raw_effort.trim();
            if !trimmed.is_empty() {
                let _ = ws
                    .config_set(Some(&target_sid), "reasoning", trimmed, profile.as_deref())
                    .await?;
            }
        }

        {
            let mut st = self.state.write().await;
            if let Some(chat) = st.direct_chats.get_mut(conversation_id) {
                if let Some(m) = clean_model {
                    chat.model = Some(m);
                }
                if let Some(p) = clean_provider {
                    chat.provider = Some(p);
                }
                if let Some(r) = reasoning_effort {
                    let trimmed = r.trim();
                    chat.reasoning_effort = if trimmed.is_empty() || trimmed == "auto" {
                        None
                    } else {
                        Some(trimmed.to_string())
                    };
                }
            }
        }
        self.emit_state().await;
        Ok(())
    }

    pub(crate) async fn list_subagents(&self, gateway_id: &str) -> CoreResult<()> {
        let ws = self.clone_ws(gateway_id).await?;
        let subs = ws.subagent_list().await?;
        let mut st = self.state.write().await;
        if let Some(gw) = st.gateways.get_mut(gateway_id) {
            gw.subagents = subs;
        }
        Ok(())
    }

    pub(crate) async fn tail_subagent(
        &self,
        gateway_id: &str,
        subagent_id: &str,
    ) -> CoreResult<()> {
        let ws = self.clone_ws(gateway_id).await?;
        let tail = ws.subagent_tail(subagent_id).await?;
        self.emit(CoreEvent::SubagentTailReceived {
            gateway_id: gateway_id.to_string(),
            subagent_id: subagent_id.to_string(),
            tail,
        });
        Ok(())
    }

    /// Resolve the unambiguous owning profile for a hosted room on `gateway_id`, rejecting
    /// cross-profile collisions or unverified owners on multi-profile gateways.
    pub(crate) async fn hosted_room_profile(
        &self,
        gateway_id: &str,
        room_id: &str,
    ) -> CoreResult<Option<String>> {
        let st = self.state.read().await;
        let Some(gw) = st.gateways.get(gateway_id) else {
            return Ok(None);
        };
        match gw.hosted_room_owners.get(room_id) {
            Some(HostedRoomOwner::Profile(Some(prof))) => Ok(Some(prof.clone())),
            // A stored unscoped owner is only trustworthy while the gateway has at most
            // one profile; once several are known it must not bypass the guard below.
            Some(HostedRoomOwner::Profile(None)) if gw.profiles.len() > 1 => {
                Err(CoreError::InvalidCommand(format!(
                    "hosted room '{room_id}' has no verified owning profile on gateway '{gateway_id}'"
                )))
            }
            Some(HostedRoomOwner::Profile(None)) => Ok(None),
            Some(HostedRoomOwner::Ambiguous) => Err(CoreError::InvalidCommand(format!(
                "hosted room '{room_id}' matched multiple profiles on gateway '{gateway_id}'"
            ))),
            None if gw.profiles.len() > 1 => Err(CoreError::InvalidCommand(format!(
                "hosted room '{room_id}' has no verified owning profile on gateway '{gateway_id}'"
            ))),
            None => Ok(gw
                .profiles
                .first()
                .map(|p| p.name.trim().to_string())
                .filter(|s| !s.is_empty())),
        }
    }

    /// Resolve the profile route for a group send, recording it on the intent (and
    /// persisting the intent) the first time, so retries verify and resend on the route
    /// of the original attempt instead of the room's current owner.
    pub(crate) async fn group_send_route(
        &self,
        intent: &mut OutboundIntent,
        gateway_id: &str,
        room_id: &str,
    ) -> CoreResult<Option<String>> {
        if intent.payload.profile_bound {
            return Ok(intent.payload.profile.clone());
        }
        match self.hosted_room_profile(gateway_id, room_id).await {
            Ok(p) => {
                intent.payload.profile = p.clone();
                intent.payload.profile_bound = true;
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                Ok(p)
            }
            Err(err) => {
                intent.payload.status = OutboundIntentStatus::FailedPreAdmission;
                intent.payload.failure_reason = Some(err.to_string());
                intent.payload.failure_retryable = Some(false);
                intent.updated_at = now_secs();
                self.persist_intent(intent).await?;
                Err(err)
            }
        }
    }

    /// Scan bounded `groups.log` pages to prove whether `event_id` is absent (`Ok(true)`) or
    /// already committed (`Ok(false)`) before retrying an uncertain `-32000` group send.
    pub(crate) async fn verify_hosted_group_event_absent(
        &self,
        gateway_id: &str,
        room_id: &str,
        event_id: &str,
    ) -> CoreResult<bool> {
        let profile = self.hosted_room_profile(gateway_id, room_id).await?;
        self.verify_hosted_group_event_absent_on_route(gateway_id, room_id, event_id, profile)
            .await
    }

    /// Like [`Self::verify_hosted_group_event_absent`], but scans the log on an
    /// already-resolved profile route instead of the room's current owner.
    pub(crate) async fn verify_hosted_group_event_absent_on_route(
        &self,
        gateway_id: &str,
        room_id: &str,
        event_id: &str,
        profile: Option<String>,
    ) -> CoreResult<bool> {
        let ws = self.clone_ws(gateway_id).await?;
        let mut since: i64 = 0;
        for _ in 0..25 {
            let log = ws
                .groups_log(room_id, since, Some(200), false, profile.as_deref())
                .await?;
            if log.events.iter().any(|ev| ev.event_id == event_id) {
                return Ok(false);
            }
            if !log.has_more {
                return Ok(true);
            }
            let next = crate::engine_room_sync::advance_room_log_cursor(
                since,
                &log.events,
                log.cursor,
                log.has_more,
            );
            if next <= since {
                return Err(CoreError::InvalidCommand(
                    "room log did not advance while verifying group send".into(),
                ));
            }
            since = next;
        }
        Err(CoreError::InvalidCommand(
            "room log exceeded verification bound".into(),
        ))
    }

    pub(crate) async fn toggle_pref(
        &self,
        conversation_id: &str,
        pin: Option<bool>,
        archive: Option<bool>,
    ) -> CoreResult<()> {
        let pref = {
            let mut st = self.state.write().await;
            let cid = st.resolve_direct_id(conversation_id);
            let entry = st.prefs.entry(cid.clone()).or_insert(ConversationPref {
                conversation_id: cid,
                is_pinned: false,
                is_archived: false,
            });
            if let Some(p) = pin {
                entry.is_pinned = p;
            }
            if let Some(a) = archive {
                entry.is_archived = a;
            }
            entry.clone()
        };
        self.store
            .lock()
            .expect("store lock")
            .save_conversation_pref(&pref)?;
        Ok(())
    }

    pub(crate) async fn set_conversation_draft(
        &self,
        conversation_id: &str,
        text: &str,
    ) -> CoreResult<()> {
        let cid = {
            let mut st = self.state.write().await;
            let cid = st.resolve_direct_id(conversation_id);
            if text.is_empty() {
                st.drafts_text.remove(&cid);
            } else {
                st.drafts_text.insert(cid.clone(), text.to_string());
            }
            cid
        };
        self.store
            .lock()
            .expect("store lock")
            .save_draft(&cid, text)?;
        Ok(())
    }
}
