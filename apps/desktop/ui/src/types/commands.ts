import type { CallRing } from "./calls";
import type {
  AgentEndpoint,
  AppStateSnapshot,
  AttachmentInput,
  GatewaySaveOutcome,
  GatewayTestResult,
  GroupCreationProgress,
  GroupMemberSpec,
} from "./core";

export type CoreCommand =
  | { command: "set_passcode"; passcode: StringOrPlain }
  | { command: "lock_app" }
  | { command: "unlock_with_passcode"; passcode: string }
  | {
      command: "register_gateway";
      endpoint: AgentEndpoint;
      secret: string;
      cf_access_client_secret?: string;
    }
  | {
      command: "import_conduit_uri";
      uri: string;
      gateway_id?: string;
      display_name?: string;
    }
  | { command: "auto_import_local" }
  | {
      command: "update_gateway";
      endpoint: AgentEndpoint;
      secret?: string;
      cf_access_client_secret?: string;
      clear_secret?: boolean;
      clear_cf_access_secret?: boolean;
    }
  | {
      command: "set_gateway_enabled";
      gateway_id: string;
      enabled: boolean;
    }
  | {
      command: "test_gateway";
      endpoint: AgentEndpoint;
      existing_gateway_id?: string;
      secret: string;
      cf_access_client_secret?: string;
    }
  | {
      command: "update_gateway_secret";
      gateway_id: string;
      secret: string;
      cf_access_client_secret?: string;
    }
  | { command: "remove_gateway"; gateway_id: string }
  | { command: "connect_gateway"; gateway_id: string }
  | { command: "disconnect_gateway"; gateway_id: string }
  | { command: "refresh_all" }
  | {
      command: "setup_gateway_multiplayer";
      gateway_id: string;
      profile?: string;
      interrupt?: boolean;
    }
  | {
      command: "link_gateways";
      host_gateway_id: string;
      target_gateway_id: string;
      mark_own?: boolean;
    }
  | { command: "set_gateway_link_own"; gateway_id: string; link_id: string; own: boolean }
  | { command: "unlink_gateway"; gateway_id: string; link_id: string }
  | { command: "open_conversation"; conversation_id: string }
  | { command: "load_more_messages"; conversation_id: string }
  | {
      command: "create_direct_chat";
      gateway_id: string;
      profile?: string;
      title?: string;
      model?: string;
      reasoning_effort?: string;
      intent_id?: string;
    }
  | {
      command: "send_message";
      conversation_id: string;
      text: string;
      thread_id?: string;
      model?: string;
      reasoning_effort?: string;
      attachments?: AttachmentInput[];
      intent_id?: string;
    }
  | { command: "retry_submission"; conversation_id: string; intent_id: string }
  | { command: "cancel_queued_prompt"; conversation_id: string; admission_id: string }
  | {
      command: "set_session_config";
      conversation_id: string;
      model?: string;
      provider?: string;
      reasoning_effort?: string;
    }
  | { command: "stop_conversation"; conversation_id: string }
  | { command: "toggle_pin_conversation"; conversation_id: string; is_pinned: boolean }
  | { command: "toggle_archive_conversation"; conversation_id: string; is_archived: boolean }
  | { command: "set_conversation_draft"; conversation_id: string; text: string }
  | {
      command: "create_group";
      name: string;
      host_gateway_id: string;
      members: GroupMemberSpec[];
      mark_own_fleet?: boolean;
    }
  | { command: "rename_group"; room_id: string; name: string }
  | { command: "disband_group"; room_id: string }
  | { command: "leave_group"; gateway_id: string; link_id: string; room_id: string }
  | {
      command: "accept_group_invite";
      gateway_id: string;
      link_id: string;
      room_id: string;
      profiles?: GroupMemberSpec[];
    }
  | { command: "decline_group_invite"; gateway_id: string; link_id: string; room_id: string }
  | {
      command: "update_room_member_choices";
      gateway_id: string;
      room_id: string;
      profile?: string;
      choices: Record<string, unknown>;
    }
  | { command: "remove_group_member"; room_id: string; member: string }
  | { command: "respond_waiting"; item_id: string; choice: string; answer_text?: string }
  | { command: "list_subagents"; gateway_id: string }
  | { command: "tail_subagent"; gateway_id: string; subagent_id: string }
  | { command: "steer_subagent"; gateway_id: string; subagent_id: string; message: string }
  | { command: "interrupt_subagent"; gateway_id: string; subagent_id: string }
  | {
      command: "update_profile_persona";
      gateway_id: string;
      profile: string;
      display_name?: string;
      bot_title?: string;
      description?: string;
      soul?: string;
      avatar_data_url?: string | null;
      clear_avatar?: boolean;
    }
  | { command: "poll_call_rings"; gateway_id: string; after?: number | null }
  | {
      command: "answer_conduit_call";
      gateway_id: string;
      call_id: string;
      session_ids: string[];
      hold_s: number;
    }
  | {
      command: "decline_conduit_call";
      gateway_id: string;
      call_id: string;
      session_ids: string[];
      outcome: string;
      title?: string;
      reason?: string;
      age_s?: number;
    }
  | { command: "request_conduit_call"; conversation_id: string; reason?: string }
  | { command: "test_conduit_call"; gateway_id: string };

type StringOrPlain = string;

export type CoreEvent =
  | { event: "state_updated"; snapshot: AppStateSnapshot }
  | { event: "group_creation_updated"; progress: GroupCreationProgress }
  | { event: "subagent_tail_received"; gateway_id: string; subagent_id: string; tail: unknown }
  | { event: "toast_notice"; level: string; message: string }
  | { event: "index_salvaged"; path: string; reason: string }
  | {
      event: "call_rings_received";
      gateway_id: string;
      rings: CallRing[];
      now: number;
      paired: boolean;
    }
  | { event: "call_state_changed"; gateway_id: string; call_id: string; state: string }
  | { event: "attachment_read"; path: string; mime: string; data_url: string }
  | { event: "gateway_tested"; result: GatewayTestResult }
  | { event: "gateway_saved"; outcome: GatewaySaveOutcome };
