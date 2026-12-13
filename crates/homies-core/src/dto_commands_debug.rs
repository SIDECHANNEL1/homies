//! Redacting `fmt::Debug` implementation for `CoreCommand`.

use std::fmt;

use crate::dto_commands::CoreCommand;

/// Reports only the byte length of optional private text so its content never reaches logs.
fn opt_len(value: &Option<String>) -> Option<usize> {
    value.as_ref().map(String::len)
}

impl fmt::Debug for CoreCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SetPasscode { .. } => f.write_str("SetPasscode { passcode: [REDACTED] }"),
            Self::UnlockWithPasscode { .. } => {
                f.write_str("UnlockWithPasscode { passcode: [REDACTED] }")
            }
            Self::RegisterGateway { endpoint, .. } => f
                .debug_struct("RegisterGateway")
                .field("endpoint_id", &endpoint.id)
                .field("enabled", &endpoint.enabled)
                .field("auth_mode", &endpoint.auth_mode)
                .field("secret", &"[REDACTED]")
                .field("cf_access_client_secret", &"[REDACTED]")
                .finish(),
            Self::UpdateGateway {
                endpoint,
                clear_secret,
                clear_cf_access_secret,
                ..
            } => f
                .debug_struct("UpdateGateway")
                .field("endpoint_id", &endpoint.id)
                .field("enabled", &endpoint.enabled)
                .field("auth_mode", &endpoint.auth_mode)
                .field("clear_secret", clear_secret)
                .field("clear_cf_access_secret", clear_cf_access_secret)
                .field("secret", &"[REDACTED]")
                .field("cf_access_client_secret", &"[REDACTED]")
                .finish(),
            Self::SetGatewayEnabled {
                gateway_id,
                enabled,
            } => f
                .debug_struct("SetGatewayEnabled")
                .field("gateway_id", gateway_id)
                .field("enabled", enabled)
                .finish(),
            Self::TestGateway {
                endpoint,
                existing_gateway_id,
                ..
            } => f
                .debug_struct("TestGateway")
                .field("endpoint_id", &endpoint.id)
                .field("existing_gateway_id", existing_gateway_id)
                .field("auth_mode", &endpoint.auth_mode)
                .field("secret", &"[REDACTED]")
                .field("cf_access_client_secret", &"[REDACTED]")
                .finish(),
            Self::ImportConduitUri {
                gateway_id,
                display_name,
                ..
            } => f
                .debug_struct("ImportConduitUri")
                .field("uri", &"[REDACTED]")
                .field("gateway_id", gateway_id)
                .field("display_name", display_name)
                .finish(),
            Self::AutoImportLocal => f.write_str("AutoImportLocal"),
            Self::UpdateGatewaySecret { gateway_id, .. } => f
                .debug_struct("UpdateGatewaySecret")
                .field("gateway_id", gateway_id)
                .field("secret", &"[REDACTED]")
                .field("cf_access_client_secret", &"[REDACTED]")
                .finish(),
            Self::RespondWaiting {
                item_id, choice, ..
            } => f
                .debug_struct("RespondWaiting")
                .field("item_id", item_id)
                .field("choice", choice)
                .field("answer_text", &"[REDACTED]")
                .finish(),
            Self::LockApp => f.write_str("LockApp"),
            Self::RemoveGateway { gateway_id } => f
                .debug_struct("RemoveGateway")
                .field("gateway_id", gateway_id)
                .finish(),
            Self::ConnectGateway { gateway_id } => f
                .debug_struct("ConnectGateway")
                .field("gateway_id", gateway_id)
                .finish(),
            Self::DisconnectGateway { gateway_id } => f
                .debug_struct("DisconnectGateway")
                .field("gateway_id", gateway_id)
                .finish(),
            Self::RefreshAll => f.write_str("RefreshAll"),
            Self::SetupGatewayMultiplayer {
                gateway_id,
                profile,
                interrupt,
            } => f
                .debug_struct("SetupGatewayMultiplayer")
                .field("gateway_id", gateway_id)
                .field("profile", profile)
                .field("interrupt", interrupt)
                .finish(),
            Self::LinkGateways {
                host_gateway_id,
                target_gateway_id,
                mark_own,
            } => f
                .debug_struct("LinkGateways")
                .field("host_gateway_id", host_gateway_id)
                .field("target_gateway_id", target_gateway_id)
                .field("mark_own", mark_own)
                .finish(),
            Self::SetGatewayLinkOwn {
                gateway_id,
                link_id,
                own,
            } => f
                .debug_struct("SetGatewayLinkOwn")
                .field("gateway_id", gateway_id)
                .field("link_id", link_id)
                .field("own", own)
                .finish(),
            Self::UnlinkGateway {
                gateway_id,
                link_id,
            } => f
                .debug_struct("UnlinkGateway")
                .field("gateway_id", gateway_id)
                .field("link_id", link_id)
                .finish(),
            Self::OpenConversation { conversation_id } => f
                .debug_struct("OpenConversation")
                .field("conversation_id", conversation_id)
                .finish(),
            Self::LoadMoreMessages { conversation_id } => f
                .debug_struct("LoadMoreMessages")
                .field("conversation_id", conversation_id)
                .finish(),
            Self::CreateDirectChat {
                gateway_id,
                profile,
                title,
                model,
                reasoning_effort,
                intent_id,
            } => f
                .debug_struct("CreateDirectChat")
                .field("gateway_id", gateway_id)
                .field("profile", profile)
                .field("title", title)
                .field("model", model)
                .field("reasoning_effort", reasoning_effort)
                .field("intent_id", intent_id)
                .finish(),
            Self::SendMessage {
                conversation_id,
                text,
                thread_id,
                model,
                reasoning_effort,
                attachments,
                intent_id,
            } => f
                .debug_struct("SendMessage")
                .field("conversation_id", conversation_id)
                .field("text_len", &text.len())
                .field("thread_id", thread_id)
                .field("model", model)
                .field("reasoning_effort", reasoning_effort)
                .field("attachment_count", &attachments.len())
                .field("intent_id", intent_id)
                .finish(),
            Self::RetrySubmission {
                conversation_id,
                intent_id,
            } => f
                .debug_struct("RetrySubmission")
                .field("conversation_id", conversation_id)
                .field("intent_id", intent_id)
                .finish(),
            Self::CancelQueuedPrompt {
                conversation_id,
                admission_id,
            } => f
                .debug_struct("CancelQueuedPrompt")
                .field("conversation_id", conversation_id)
                .field("admission_id", admission_id)
                .finish(),
            Self::ReadAttachment { path } => f
                .debug_struct("ReadAttachment")
                .field("path_len", &path.len())
                .finish(),
            Self::SetSessionConfig {
                conversation_id,
                model,
                provider,
                reasoning_effort,
            } => f
                .debug_struct("SetSessionConfig")
                .field("conversation_id", conversation_id)
                .field("model", model)
                .field("provider", provider)
                .field("reasoning_effort", reasoning_effort)
                .finish(),
            Self::StopConversation { conversation_id } => f
                .debug_struct("StopConversation")
                .field("conversation_id", conversation_id)
                .finish(),
            Self::TogglePinConversation {
                conversation_id,
                is_pinned,
            } => f
                .debug_struct("TogglePinConversation")
                .field("conversation_id", conversation_id)
                .field("is_pinned", is_pinned)
                .finish(),
            Self::ToggleArchiveConversation {
                conversation_id,
                is_archived,
            } => f
                .debug_struct("ToggleArchiveConversation")
                .field("conversation_id", conversation_id)
                .field("is_archived", is_archived)
                .finish(),
            Self::SetConversationDraft {
                conversation_id,
                text,
            } => f
                .debug_struct("SetConversationDraft")
                .field("conversation_id", conversation_id)
                .field("text_len", &text.len())
                .finish(),
            Self::CreateGroup {
                name,
                host_gateway_id,
                members,
                mark_own_fleet,
            } => f
                .debug_struct("CreateGroup")
                .field("name", name)
                .field("host_gateway_id", host_gateway_id)
                .field("member_count", &members.len())
                .field("mark_own_fleet", mark_own_fleet)
                .finish(),
            Self::RenameGroup { room_id, name } => f
                .debug_struct("RenameGroup")
                .field("room_id", room_id)
                .field("name", name)
                .finish(),
            Self::DisbandGroup { room_id } => f
                .debug_struct("DisbandGroup")
                .field("room_id", room_id)
                .finish(),
            Self::LeaveGroup {
                gateway_id,
                link_id,
                room_id,
            } => f
                .debug_struct("LeaveGroup")
                .field("gateway_id", gateway_id)
                .field("link_id", link_id)
                .field("room_id", room_id)
                .finish(),
            Self::AcceptGroupInvite {
                gateway_id,
                link_id,
                room_id,
                profiles,
            } => f
                .debug_struct("AcceptGroupInvite")
                .field("gateway_id", gateway_id)
                .field("link_id", link_id)
                .field("room_id", room_id)
                .field("profiles", &profiles.len())
                .finish(),
            Self::DeclineGroupInvite {
                gateway_id,
                link_id,
                room_id,
            } => f
                .debug_struct("DeclineGroupInvite")
                .field("gateway_id", gateway_id)
                .field("link_id", link_id)
                .field("room_id", room_id)
                .finish(),
            Self::UpdateRoomMemberChoices {
                gateway_id,
                room_id,
                profile,
                ..
            } => f
                .debug_struct("UpdateRoomMemberChoices")
                .field("gateway_id", gateway_id)
                .field("room_id", room_id)
                .field("profile", profile)
                .finish(),
            Self::RemoveGroupMember { room_id, member } => f
                .debug_struct("RemoveGroupMember")
                .field("room_id", room_id)
                .field("member", member)
                .finish(),
            Self::ListSubagents { gateway_id } => f
                .debug_struct("ListSubagents")
                .field("gateway_id", gateway_id)
                .finish(),
            Self::TailSubagent {
                gateway_id,
                subagent_id,
            } => f
                .debug_struct("TailSubagent")
                .field("gateway_id", gateway_id)
                .field("subagent_id", subagent_id)
                .finish(),
            Self::UpdateProfilePersona {
                gateway_id,
                profile,
                display_name,
                description,
                soul,
                title,
                avatar_data_url,
                clear_avatar,
            } => f
                .debug_struct("UpdateProfilePersona")
                .field("gateway_id", gateway_id)
                .field("profile", profile)
                .field("display_name", display_name)
                .field("description_len", &opt_len(description))
                .field("soul_len", &opt_len(soul))
                .field("title", title)
                .field("avatar_data_url_len", &opt_len(avatar_data_url))
                .field("clear_avatar", clear_avatar)
                .finish(),
            Self::SteerSubagent {
                gateway_id,
                subagent_id,
                message,
            } => f
                .debug_struct("SteerSubagent")
                .field("gateway_id", gateway_id)
                .field("subagent_id", subagent_id)
                .field("message_len", &message.len())
                .finish(),
            Self::InterruptSubagent {
                gateway_id,
                subagent_id,
            } => f
                .debug_struct("InterruptSubagent")
                .field("gateway_id", gateway_id)
                .field("subagent_id", subagent_id)
                .finish(),
            Self::PollCallRings { gateway_id, after } => f
                .debug_struct("PollCallRings")
                .field("gateway_id", gateway_id)
                .field("after", after)
                .finish(),
            Self::AnswerConduitCall {
                gateway_id,
                call_id,
                session_ids,
                hold_s,
            } => f
                .debug_struct("AnswerConduitCall")
                .field("gateway_id", gateway_id)
                .field("call_id", call_id)
                .field("session_count", &session_ids.len())
                .field("hold_s", hold_s)
                .finish(),
            Self::DeclineConduitCall {
                gateway_id,
                call_id,
                session_ids,
                outcome,
                title,
                reason,
                age_s,
            } => f
                .debug_struct("DeclineConduitCall")
                .field("gateway_id", gateway_id)
                .field("call_id", call_id)
                .field("session_count", &session_ids.len())
                .field("outcome", outcome)
                .field("title_len", &title.len())
                .field("reason_len", &reason.len())
                .field("age_s", age_s)
                .finish(),
            Self::RequestConduitCall {
                conversation_id,
                reason,
            } => f
                .debug_struct("RequestConduitCall")
                .field("conversation_id", conversation_id)
                .field("reason_len", &reason.len())
                .finish(),
            Self::TestConduitCall { gateway_id } => f
                .debug_struct("TestConduitCall")
                .field("gateway_id", gateway_id)
                .finish(),
        }
    }
}
