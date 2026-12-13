// Exact TypeScript wire contract matching homies-core and homies-hermes.

export type {
  ActiveCall,
  CallHistoryEntry,
  CallParticipant,
  CallRing,
  IncomingCall,
  OutgoingCall,
} from "./calls";

export type {
  IdentityFileId,
  IdentityFileReadResult,
  IdentityFileWriteResult,
  InspectorTab,
} from "./identity";

export type GatewayAuthMode = "auto" | "password" | "token";

export interface AgentEndpoint {
  id: string;
  display_name: string;
  base_http_url: string;
  profile?: string | null;
  enabled: boolean;
  role_tag?: string | null;
  auth_mode: GatewayAuthMode;
  username?: string | null;
  accent_color?: string | null;
  cf_access_client_id?: string | null;
  extra_headers?: Record<string, string>;
}

export interface ProfileInfo {
  name: string;
  display_name?: string | null;
  active: boolean;
  model?: string | null;
  has_avatar?: boolean;
  description?: string | null;
  bot_title?: string | null;
  soul?: string | null;
  ui_meta?: Record<string, unknown> | null;
  ui_meta_revisions?: number | null;
}

export interface ModelCapability {
  reasoning: boolean;
  fast: boolean;
}

export interface GatewayModelProvider {
  slug: string;
  name: string;
  is_current: boolean;
  models: string[];
  capabilities?: Record<string, ModelCapability>;
}

export interface SubagentInfo {
  id: string;
  name?: string | null;
  role?: string | null;
  status?: string | null;
  session_id?: string | null;
  model?: string | null;
  gateway_id?: string | null;
  profile?: string | null;
  tail_preview?: string | null;
  started_at?: number | null;
}

export interface ConduitLink {
  id: string;
  name: string;
  status: string;
  words: string[];
  created_at: number;
  plugin?: string | null;
  kinds: string[];
  own?: boolean | null;
  their_own?: boolean | null;
  own_link: boolean;
}

export type ConversationKind = "direct" | "group";

export type RoomTransportKind = "host_rpc" | "member_copy" | "draft_only" | "invite_pending";

export interface UnifiedRoomMember {
  member_id: string;
  handle: string;
  display_name: string;
  profile?: string | null;
  gateway_id?: string | null;
  gateway_label?: string | null;
  is_host_member: boolean;
  is_own_gateway: boolean;
  status: string;
  activity_status?: string | null;
  takes_part?: string | null;
  tools_tier?: string | null;
  daily_limit?: number | null;
}

export interface UnifiedConversationSummary {
  id: string;
  kind: ConversationKind;
  title: string;
  gateway_id: string;
  gateway_labels: string[];
  participating_gateway_ids: string[];
  profile?: string | null;
  model?: string | null;
  provider?: string | null;
  reasoning_effort?: string | null;
  session_id?: string | null;
  room_id?: string | null;
  authority_gateway_id?: string | null;
  transport?: RoomTransportKind | null;
  subject_mismatch_notice?: string | null;
  is_own_fleet: boolean;
  member_count: number;
  members: UnifiedRoomMember[];
  working: boolean;
  blocked: boolean;
  live_status_label?: string | null;
  last_message_preview?: string | null;
  last_message_date?: number | null;
  unread_count: number;
  waiting_count: number;
  is_pinned: boolean;
  is_archived: boolean;
  draft_text?: string | null;
  latest_seq: number;
}

export interface ToolEventView {
  call_id: string;
  name: string;
  arguments: unknown;
  output?: unknown;
  is_error: boolean;
  completed: boolean;
}

export interface MessageAttachment {
  path: string;
  mime: string;
  name?: string | null;
  size?: number | null;
  url?: string | null;
}

export interface ComposerAttachment {
  id: string;
  name: string;
  mime: string;
  size: number;
  dataUrl: string;
  dataBase64: string;
}

export interface AttachmentInput {
  name: string;
  mime: string;
  data_base64: string;
}

export type { CoreCommand, CoreEvent } from "./commands";

export interface TurnFailureView {
  failure_reason?: string | null;
  failure_code?: string | null;
  failure_retryable?: boolean | null;
  partial: boolean;
  tool_count?: number | null;
}

export interface UnifiedMessage {
  id: string;
  conversation_id: string;
  seq: number;
  role: string;
  sender_name: string;
  sender_handle?: string | null;
  sender_gateway_label?: string | null;
  is_outgoing: boolean;
  text: string;
  reasoning?: string | null;
  tool_events: ToolEventView[];
  attachments?: MessageAttachment[];
  timestamp: number;
  thread_id?: string | null;
  delivery_status?: string | null;
  submission_id?: string | null;
  client_id?: string | null;
  admission_id?: string | null;
  event_kind: string;
  failure?: TurnFailureView | null;
}

export type WaitingItemKind =
  | "approval"
  | "clarify"
  | "room_approval"
  | "room_retry"
  | "room_discard"
  | "room_invite"
  | "sudo"
  | "secret";

export interface WaitingItemView {
  id: string;
  kind: WaitingItemKind;
  gateway_id: string;
  gateway_label: string;
  conversation_id?: string | null;
  room_id?: string | null;
  session_id?: string | null;
  agent_label: string;
  title: string;
  detail: string;
  command?: string | null;
  options: string[];
  metadata: Record<string, unknown>;
}

export interface GatewayView {
  gateway_id: string;
  display_name: string;
  instance_id?: string | null;
  base_http_url: string;
  default_profile?: string | null;
  auth_mode: GatewayAuthMode;
  username?: string | null;
  role_tag?: string | null;
  accent_color?: string | null;
  cf_access_client_id?: string | null;
  has_stored_secret?: boolean;
  awaitingImportCredentials?: boolean;
  has_cf_access_secret?: boolean;
  enabled: boolean;
  connected: boolean;
  connecting: boolean;
  loopback?: boolean;
  server_version?: string | null;
  authenticated_user?: string | null;
  authority_gateway_id?: string | null;
  conduit_plugin_available: boolean;
  rooms_supported: boolean;
  rooms_setup_ready: boolean;
  identity_words: string[];
  profiles: ProfileInfo[];
  profile_avatars?: Record<string, string>;
  model_providers?: GatewayModelProvider[];
  current_model?: string | null;
  current_provider?: string | null;
  seatable_profiles: string[];
  links: ConduitLink[];
  direct_chat_count: number;
  group_count: number;
  waiting_count: number;
  last_error?: string | null;
}

export interface GroupCreationProgress {
  in_progress: boolean;
  step: string;
  detail?: string | null;
  error?: string | null;
  created_room_id?: string | null;
}

export interface FleetHealth {
  connected_gateways: number;
  total_gateways: number;
  active_groups: number;
  pending_waiting: number;
  last_error?: string | null;
}

export interface AppStateSnapshot {
  locked: boolean;
  gateways: GatewayView[];
  conversations: UnifiedConversationSummary[];
  open_conversation_id?: string | null;
  open_messages: UnifiedMessage[];
  open_has_more: boolean;
  open_streaming_thinking: string;
  open_streaming_text: string;
  open_tool_events: ToolEventView[];
  open_subagents: SubagentInfo[];
  waiting_items: WaitingItemView[];
  group_creation: GroupCreationProgress;
  health: FleetHealth;
  salvaged_from_corruption: boolean;
}

export interface GroupMemberSpec {
  gateway_id: string;
  profile: string;
  handle: string;
  display_name: string;
}

export interface GatewayTestResult {
  endpoint_id: string;
  base_http_url: string;
  ok: boolean;
  server_version?: string | null;
  authenticated_user?: string | null;
  conduit_plugin_available: boolean;
  instance_id?: string | null;
  latency_ms: number;
  message: string;
}

export interface GatewaySaveOutcome {
  gateway_id: string;
  saved: boolean;
  connection_attempted: boolean;
  connected: boolean;
  connection_error?: string | null;
}

export type SettingsSection = "gateways" | "appearance" | "security";

export interface DirectContactTarget {
  gatewayId: string;
  profile: string;
}

export type DirtyBoxTab = "homies" | "chats";

export type ScopeFilter = "dirty_box" | "groups" | "needs";
