//! Core UI-agnostic domain engine coordinating multi-gateway Hermes & Conduit state,
//! encrypted `LocalIndexStore`, `KeyStore`, and live background synchronization.

mod startup;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use homies_hermes::{FleetRegistry, GatewayClient, GatewayConnection, GatewayHttpClient};
use homies_security::{DerivedWrap, KeyStore, MasterKey};
use tokio::sync::{broadcast, Mutex as AsyncMutex, RwLock};
use tokio::task::JoinHandle;

use crate::dto::{CoreCommand, CoreEvent};
use crate::engine_config::PersonaEdit;
use crate::engine_history::DirectRefreshGate;
use crate::engine_messaging::SendMessageInput;
use crate::error::{CoreError, CoreResult};
use crate::state::AppState;
use crate::store::LocalIndexStore;
use crate::waiting_answers::WaitingAnswers;

#[derive(serde::Deserialize)]
struct CallRings {
    rings: Vec<serde_json::Value>,
    now: f64,
    paired: bool,
}

pub(crate) struct ConnectedGateway {
    pub http: GatewayHttpClient,
    pub ws: GatewayConnection,
    pub ws_task: JoinHandle<()>,
    pub sync_lock: Arc<AsyncMutex<()>>,
    pub display_name: String,
}

/// UI-agnostic multi-gateway domain engine for the Homies Conduit wrapper.
pub struct HomiesEngine {
    pub(crate) gateway_client: GatewayClient,
    pub(crate) fleet: Mutex<FleetRegistry>,
    pub(crate) connections: AsyncMutex<HashMap<String, ConnectedGateway>>,
    pub(crate) keystore: Arc<dyn KeyStore>,
    pub(crate) store: Mutex<LocalIndexStore>,
    pub(crate) state: Arc<RwLock<AppState>>,
    pub(crate) events_tx: broadcast::Sender<CoreEvent>,
    pub(crate) passcode_wrap: Mutex<Option<DerivedWrap>>,
    pub(crate) master_key: MasterKey,
    pub(crate) direct_refresh: DirectRefreshGate,
    /// Duplicate-safe answers to waiting cards (approve/clarify/retry).
    pub(crate) waiting_answers: Mutex<WaitingAnswers>,
    /// Client `intent_id`s currently executing to prevent duplicate concurrent RPC dispatch.
    pub(crate) in_flight_intents: Mutex<HashSet<String>>,
    pub(crate) sync_task: Mutex<Option<JoinHandle<()>>>,
    /// Active bounded reconnect loops keyed by gateway id.
    pub(crate) reconnect_tasks: Mutex<HashMap<String, JoinHandle<()>>>,
}

impl HomiesEngine {
    /// Dispatches a typed `CoreCommand` into the domain engine.
    pub async fn dispatch(self: &Arc<Self>, command: CoreCommand) -> CoreResult<CoreEvent> {
        if self.state.read().await.locked
            && !matches!(command, CoreCommand::UnlockWithPasscode { .. })
        {
            return Err(CoreError::Locked(
                "Homies is locked; unlock with passcode first".to_string(),
            ));
        }

        match command {
            CoreCommand::SetPasscode { passcode } => self.handle_set_passcode(&passcode).await?,
            CoreCommand::LockApp => self.handle_lock_app().await?,
            CoreCommand::UnlockWithPasscode { passcode } => {
                self.handle_unlock_with_passcode(&passcode).await?
            }
            CoreCommand::RegisterGateway {
                endpoint,
                secret,
                cf_access_client_secret,
            } => {
                self.register_gateway(endpoint, &secret, cf_access_client_secret.as_deref())
                    .await?;
            }
            CoreCommand::ImportConduitUri {
                uri,
                gateway_id,
                display_name,
            } => {
                self.import_conduit_uri(&uri, gateway_id.as_deref(), display_name.as_deref())
                    .await?;
            }
            CoreCommand::AutoImportLocal => {
                let _ = self.auto_import_local_sources().await?;
            }
            CoreCommand::UpdateGatewaySecret {
                gateway_id,
                secret,
                cf_access_client_secret,
            } => {
                self.update_gateway_secret(
                    &gateway_id,
                    &secret,
                    cf_access_client_secret.as_deref(),
                )
                .await?;
            }
            CoreCommand::RemoveGateway { gateway_id } => self.remove_gateway(&gateway_id).await?,
            CoreCommand::ConnectGateway { gateway_id } => self.connect_gateway(&gateway_id).await?,
            CoreCommand::DisconnectGateway { gateway_id } => {
                self.disconnect_gateway(&gateway_id).await?;
            }
            CoreCommand::RefreshAll => self.refresh_all_gateways().await?,
            CoreCommand::SetIncludeHiddenSessions { include_hidden } => {
                self.handle_set_include_hidden_sessions(include_hidden)
                    .await?;
            }
            CoreCommand::SetupGatewayMultiplayer {
                gateway_id,
                profile,
                interrupt,
            } => {
                self.setup_gateway_multiplayer(&gateway_id, profile.as_deref(), interrupt)
                    .await?;
            }
            CoreCommand::LinkGateways {
                host_gateway_id,
                target_gateway_id,
                mark_own,
            } => {
                self.link_gateways(&host_gateway_id, &target_gateway_id, mark_own)
                    .await?;
            }
            CoreCommand::SetGatewayLinkOwn {
                gateway_id,
                link_id,
                own,
            } => {
                self.set_gateway_link_own(&gateway_id, &link_id, own)
                    .await?;
            }
            CoreCommand::UnlinkGateway {
                gateway_id,
                link_id,
            } => {
                self.unlink_gateway(&gateway_id, &link_id).await?;
            }
            CoreCommand::OpenConversation { conversation_id } => {
                self.open_conversation(&conversation_id).await?;
            }
            CoreCommand::LoadMoreMessages { conversation_id } => {
                self.load_more_messages(&conversation_id).await?;
            }
            CoreCommand::CreateDirectChat {
                gateway_id,
                profile,
                title,
                model,
                reasoning_effort,
                intent_id,
            } => {
                self.create_direct_chat(
                    &gateway_id,
                    profile.as_deref(),
                    title.as_deref(),
                    model.as_deref(),
                    reasoning_effort.as_deref(),
                    intent_id.as_deref(),
                )
                .await?;
            }
            CoreCommand::SendMessage {
                conversation_id,
                text,
                thread_id,
                model,
                reasoning_effort,
                attachments,
                intent_id,
            } => {
                self.send_message(SendMessageInput {
                    conversation_id: &conversation_id,
                    text: &text,
                    thread_id: thread_id.as_deref(),
                    model: model.as_deref(),
                    reasoning_effort: reasoning_effort.as_deref(),
                    attachments: &attachments,
                    intent_id: intent_id.as_deref(),
                })
                .await?;
            }
            CoreCommand::RetrySubmission {
                conversation_id,
                intent_id,
            } => {
                self.retry_submission(&conversation_id, &intent_id).await?;
            }
            CoreCommand::CancelQueuedPrompt {
                conversation_id,
                admission_id,
            } => {
                self.cancel_queued_prompt(&conversation_id, &admission_id)
                    .await?;
            }
            CoreCommand::ReadAttachment { path } => {
                let event = self.read_attachment(&path).await?;
                return Ok(self.publish_event(event));
            }
            CoreCommand::SetSessionConfig {
                conversation_id,
                model,
                provider,
                reasoning_effort,
            } => {
                self.set_session_config(
                    &conversation_id,
                    model.as_deref(),
                    provider.as_deref(),
                    reasoning_effort.as_deref(),
                )
                .await?;
            }
            CoreCommand::StopConversation { conversation_id } => {
                self.stop_conversation(&conversation_id).await?;
            }
            CoreCommand::TogglePinConversation {
                conversation_id,
                is_pinned,
            } => {
                self.toggle_pref(&conversation_id, Some(is_pinned), None)
                    .await?;
            }
            CoreCommand::ToggleArchiveConversation {
                conversation_id,
                is_archived,
            } => {
                self.toggle_pref(&conversation_id, None, Some(is_archived))
                    .await?;
            }
            CoreCommand::SetConversationDraft {
                conversation_id,
                text,
            } => {
                self.set_conversation_draft(&conversation_id, &text).await?;
            }
            CoreCommand::CreateGroup {
                name,
                host_gateway_id,
                members,
                mark_own_fleet,
            } => {
                self.create_group(&name, &host_gateway_id, &members, mark_own_fleet)
                    .await?;
            }
            CoreCommand::RenameGroup { room_id, name } => {
                self.rename_group(&room_id, &name).await?;
            }
            CoreCommand::DisbandGroup { room_id } => self.disband_group(&room_id).await?,
            CoreCommand::LeaveGroup {
                gateway_id,
                link_id,
                room_id,
            } => {
                self.leave_group(&gateway_id, &link_id, &room_id).await?;
            }
            CoreCommand::AcceptGroupInvite {
                gateway_id,
                link_id,
                room_id,
                profiles,
            } => {
                self.accept_group_invite(&gateway_id, &link_id, &room_id, &profiles)
                    .await?;
            }
            CoreCommand::DeclineGroupInvite {
                gateway_id,
                link_id,
                room_id,
            } => {
                self.decline_group_invite(&gateway_id, &link_id, &room_id)
                    .await?;
            }
            CoreCommand::UpdateRoomMemberChoices {
                gateway_id,
                room_id,
                profile,
                choices,
            } => {
                self.update_room_member_choices(&gateway_id, &room_id, profile.as_deref(), choices)
                    .await?;
            }
            CoreCommand::RemoveGroupMember { room_id, member } => {
                self.remove_group_member(&room_id, &member).await?;
            }
            CoreCommand::RespondWaiting {
                item_id,
                choice,
                answer_text,
            } => {
                self.respond_waiting(&item_id, &choice, answer_text.as_deref())
                    .await?;
            }
            CoreCommand::UpdateProfilePersona {
                gateway_id,
                profile,
                display_name,
                description,
                soul,
                title,
                avatar_data_url,
                clear_avatar,
            } => {
                let persona = PersonaEdit {
                    display_name,
                    description,
                    soul,
                    title,
                    avatar_data_url,
                    clear_avatar,
                };
                self.update_profile_persona(&gateway_id, &profile, persona)
                    .await?;
            }
            CoreCommand::SteerSubagent {
                gateway_id,
                subagent_id,
                message,
            } => {
                self.clone_ws(&gateway_id)
                    .await?
                    .subagent_steer(&subagent_id, &message)
                    .await?;
            }
            CoreCommand::InterruptSubagent {
                gateway_id,
                subagent_id,
            } => {
                self.clone_ws(&gateway_id)
                    .await?
                    .subagent_interrupt(&subagent_id)
                    .await?;
            }
            CoreCommand::PollCallRings { gateway_id, after } => {
                let response = self
                    .clone_http(&gateway_id)
                    .await?
                    .get_call_rings(after)
                    .await?;
                let rings: CallRings = serde_json::from_value(response)?;
                return Ok(self.publish_event(CoreEvent::CallRingsReceived {
                    gateway_id,
                    rings: rings.rings.into(),
                    now: rings.now,
                    paired: rings.paired,
                }));
            }
            CoreCommand::AnswerConduitCall {
                gateway_id,
                call_id,
                hold_s,
                ..
            } => {
                self.clone_http(&gateway_id)
                    .await?
                    .put_call_presence(hold_s)
                    .await?;
                return Ok(self.publish_event(CoreEvent::CallStateChanged {
                    gateway_id,
                    call_id,
                    state: "answered".into(),
                }));
            }
            CoreCommand::DeclineConduitCall {
                gateway_id,
                call_id,
                session_ids,
                outcome,
                title,
                reason,
                age_s,
            } => {
                let http = self.clone_http(&gateway_id).await?;
                http.post_call_outcome(&call_id, &session_ids, &outcome, &title, &reason, age_s)
                    .await?;
                let released = http.put_call_presence(0).await;
                let event = self.publish_event(CoreEvent::CallStateChanged {
                    gateway_id,
                    call_id,
                    state: outcome,
                });
                released?;
                return Ok(event);
            }
            CoreCommand::RequestConduitCall {
                conversation_id,
                reason,
            } => {
                let prompt = format!("Use conduit_call_user with asked_by_user=true. Say this reason in one short spoken sentence: {}", reason.trim());
                self.send_message(SendMessageInput {
                    conversation_id: &conversation_id,
                    text: &prompt,
                    thread_id: None,
                    model: None,
                    reasoning_effort: None,
                    attachments: &[],
                    intent_id: None,
                })
                .await?;
            }
            CoreCommand::TestConduitCall { gateway_id } => {
                self.clone_http(&gateway_id).await?.post_call_test().await?;
            }
            CoreCommand::ListSubagents { gateway_id } => {
                self.list_subagents(&gateway_id).await?;
            }
            CoreCommand::TailSubagent {
                gateway_id,
                subagent_id,
            } => {
                self.tail_subagent(&gateway_id, &subagent_id).await?;
            }
        }

        let snap = self.snapshot().await;
        let event = CoreEvent::StateUpdated {
            snapshot: Box::new(snap),
        };
        Ok(self.publish_event(event))
    }
}

pub(crate) fn gateway_secret_account(id: &str) -> String {
    format!("homies:gw:{id}:secret")
}

pub(crate) fn gateway_cf_secret_account(id: &str) -> String {
    format!("homies:gw:{id}:cf_secret")
}
