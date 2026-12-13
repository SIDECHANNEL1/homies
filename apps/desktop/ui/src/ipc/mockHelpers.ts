import type {
  AgentEndpoint,
  AppStateSnapshot,
  CallRing,
  CoreCommand,
  GatewayView,
  UnifiedConversationSummary,
  UnifiedMessage,
} from "../types/core";

export function createRegisteredGateway(
  endpoint: AgentEndpoint,
  hasStoredSecret = false,
  hasCfAccessSecret = false,
): GatewayView {
  const live = endpoint.enabled;
  return {
    gateway_id: endpoint.id,
    display_name: endpoint.display_name,
    base_http_url: endpoint.base_http_url,
    default_profile: endpoint.profile ?? null,
    auth_mode: endpoint.auth_mode,
    username: endpoint.username ?? null,
    role_tag: endpoint.role_tag ?? null,
    accent_color: endpoint.accent_color ?? "#3390EC",
    cf_access_client_id: endpoint.cf_access_client_id ?? null,
    has_stored_secret: hasStoredSecret,
    has_cf_access_secret: hasCfAccessSecret,
    enabled: endpoint.enabled,
    connected: live,
    connecting: false,
    server_version: live ? "0.24.0" : null,
    authenticated_user: live ? (endpoint.username ?? "local") : null,
    conduit_plugin_available: live,
    rooms_supported: live,
    rooms_setup_ready: live,
    identity_words: live ? ["north", "oak", "pine", "quartz"] : [],
    profiles: live ? [{ name: "default", display_name: endpoint.display_name, active: true }] : [],
    seatable_profiles: live ? ["default"] : [],
    links: [],
    direct_chat_count: 0,
    group_count: 0,
    waiting_count: 0,
    last_error: null,
  };
}

export function createImportedWillowGateway(): GatewayView {
  return {
    gateway_id: "willow",
    display_name: "Willow",
    base_http_url: "https://gateway.example",
    auth_mode: "password",
    username: "operator",
    role_tag: "Conduit.app",
    accent_color: "#3390EC",
    cf_access_client_id: null,
    enabled: false,
    awaitingImportCredentials: true,
    connected: false,
    connecting: false,
    server_version: null,
    authenticated_user: null,
    conduit_plugin_available: false,
    rooms_supported: false,
    rooms_setup_ready: false,
    identity_words: [],
    profiles: [],
    seatable_profiles: [],
    links: [],
    direct_chat_count: 0,
    group_count: 0,
    waiting_count: 0,
    last_error: "Imported from Conduit.app — enter password or token to connect.",
  };
}

export function createOlderMockMessages(
  conversationId: string,
  existing: UnifiedMessage[],
  nextSeq: () => number,
): UnifiedMessage[] {
  const earliest = existing[0];
  const baseTs = (earliest?.timestamp ?? Math.floor(Date.now() / 1000)) - 900;
  const baseSeq = Math.max(0, (earliest?.seq ?? 1) - 2);
  return [
    {
      id: `hist-${nextSeq()}`,
      conversation_id: conversationId,
      seq: baseSeq,
      role: "user",
      sender_name: "You",
      is_outgoing: true,
      text: "Load earlier gateway telemetry and handshake state.",
      tool_events: [],
      timestamp: baseTs - 60,
      delivery_status: "delivered",
      event_kind: "message.user",
    },
    {
      id: `hist-${nextSeq()}`,
      conversation_id: conversationId,
      seq: baseSeq + 1,
      role: "assistant",
      sender_name: "Gateway Archive",
      sender_handle: "archive",
      is_outgoing: false,
      reasoning: "Fetched archived transcript slice prior to current session cursor.",
      text: "Earlier transcript history loaded cleanly.",
      tool_events: [],
      timestamp: baseTs,
      delivery_status: "delivered",
      event_kind: "message.assistant",
    },
  ];
}

export function applyPersonaUpdate(
  gateways: GatewayView[],
  cmd: Extract<CoreCommand, { command: "update_profile_persona" }>,
): GatewayView[] {
  return gateways.map((gw) => {
    if (gw.gateway_id !== cmd.gateway_id) return gw;
    const existingIdx = gw.profiles.findIndex((p) => p.name === cmd.profile);
    const prev = existingIdx >= 0 ? gw.profiles[existingIdx] : { name: cmd.profile, active: false };
    const clearAvatar = Boolean(cmd.clear_avatar) || cmd.avatar_data_url === null;

    const updatedProfile = {
      ...prev,
      display_name:
        cmd.display_name !== undefined ? cmd.display_name : prev.display_name ?? cmd.profile,
      bot_title: cmd.bot_title !== undefined ? (cmd.bot_title || null) : prev.bot_title ?? null,
      description:
        cmd.description !== undefined ? (cmd.description || null) : prev.description ?? null,
      soul: cmd.soul !== undefined ? (cmd.soul || null) : prev.soul ?? null,
      has_avatar: clearAvatar
        ? false
        : typeof cmd.avatar_data_url === "string" && cmd.avatar_data_url.length > 0
          ? true
          : prev.has_avatar ?? false,
    };
    const nextProfiles =
      existingIdx >= 0
        ? gw.profiles.map((p, i) => (i === existingIdx ? updatedProfile : p))
        : [...gw.profiles, updatedProfile];

    const nextAvatars = { ...(gw.profile_avatars ?? {}) };
    if (clearAvatar) {
      delete nextAvatars[cmd.profile];
    } else if (typeof cmd.avatar_data_url === "string" && cmd.avatar_data_url.length > 0) {
      nextAvatars[cmd.profile] = cmd.avatar_data_url;
    }

    return {
      ...gw,
      profiles: nextProfiles,
      profile_avatars: nextAvatars,
    };
  });
}

export function applyMockSendMessage(
  snapshot: AppStateSnapshot,
  messagesByConv: Record<string, UnifiedMessage[]>,
  cmd: Extract<CoreCommand, { command: "send_message" }>,
  seq: number,
): void {
  const list = messagesByConv[cmd.conversation_id] ?? [];
  const msg: UnifiedMessage = {
    id: `mock-msg-${seq}`,
    conversation_id: cmd.conversation_id,
    seq: list.length + 1,
    role: "user",
    sender_name: "You",
    is_outgoing: true,
    text: cmd.text,
    tool_events: [],
    timestamp: Math.floor(Date.now() / 1000),
    delivery_status: "delivered",
    submission_id: cmd.intent_id ?? null,
    event_kind: "message.user",
  };
  messagesByConv[cmd.conversation_id] = [...list, msg];
  snapshot.conversations = snapshot.conversations.map((c) =>
    c.id === cmd.conversation_id
      ? {
          ...c,
          last_message_preview: cmd.text,
          draft_text: null,
          latest_seq: msg.seq,
          model: cmd.model ?? c.model ?? null,
          reasoning_effort: cmd.reasoning_effort ?? c.reasoning_effort ?? null,
        }
      : c,
  );
}

export function applyMockSessionConfig(
  snapshot: AppStateSnapshot,
  cmd: Extract<CoreCommand, { command: "set_session_config" }>,
): void {
  snapshot.conversations = snapshot.conversations.map((c) => {
    if (c.id !== cmd.conversation_id) return c;
    const nextEffort =
      cmd.reasoning_effort !== undefined
        ? cmd.reasoning_effort || null
        : c.reasoning_effort ?? null;
    return {
      ...c,
      model: cmd.model ?? c.model ?? null,
      provider: cmd.provider ?? c.provider ?? null,
      reasoning_effort: nextEffort,
    };
  });
}

export function createMockDirectSummary(
  cmd: Extract<CoreCommand, { command: "create_direct_chat" }>,
  gateways: GatewayView[],
  seq: number,
): UnifiedConversationSummary {
  const id = `dm:${cmd.gateway_id}:sess-${seq}`;
  const gw = gateways.find((g) => g.gateway_id === cmd.gateway_id);
  const profileName =
    cmd.profile?.trim() ||
    gw?.profiles.find((p) => p.active)?.name ||
    gw?.profiles[0]?.name ||
    "default";
  const profileInfo = gw?.profiles.find((p) => p.name === profileName);
  const resolvedModel =
    cmd.model?.trim() || profileInfo?.model || gw?.current_model || null;
  const resolvedProvider =
    (resolvedModel &&
      gw?.model_providers?.find((gp) => gp.models.includes(resolvedModel))?.slug) ||
    gw?.current_provider ||
    null;
  const defaultTitle =
    profileInfo?.display_name?.trim() ||
    `${gw?.display_name ?? cmd.gateway_id} Chat`;

  return {
    id,
    kind: "direct",
    title: cmd.title?.trim() || defaultTitle,
    gateway_id: cmd.gateway_id,
    gateway_labels: [gw?.display_name ?? cmd.gateway_id],
    participating_gateway_ids: [cmd.gateway_id],
    profile: profileName,
    model: resolvedModel,
    provider: resolvedProvider,
    reasoning_effort: cmd.reasoning_effort ?? null,
    session_id: `sess-${seq}`,
    is_own_fleet: true,
    member_count: 1,
    members: [],
    working: false,
    blocked: false,
    last_message_preview: "New conversation",
    last_message_date: Math.floor(Date.now() / 1000),
    unread_count: 0,
    waiting_count: 0,
    is_pinned: false,
    is_archived: false,
    latest_seq: 0,
  };
}

export function createMockGroupSummary(
  cmd: Extract<CoreCommand, { command: "create_group" }>,
  seq: number,
): { roomId: string; conv: UnifiedConversationSummary } {
  const roomId = `conduit-grp-${seq}`;
  const convId = `room:${roomId}`;
  const labels = Array.from(new Set(cmd.members.map((m) => m.gateway_id)));
  const conv: UnifiedConversationSummary = {
    id: convId,
    kind: "group",
    title: cmd.name,
    gateway_id: cmd.host_gateway_id,
    gateway_labels: labels,
    participating_gateway_ids: labels,
    room_id: roomId,
    transport: "host_rpc",
    is_own_fleet: Boolean(cmd.mark_own_fleet),
    member_count: cmd.members.length,
    members: cmd.members.map((m, i) => ({
      member_id: `m-${i}`,
      handle: m.handle,
      display_name: m.display_name,
      profile: m.profile,
      gateway_id: m.gateway_id,
      gateway_label: m.gateway_id,
      is_host_member: m.gateway_id === cmd.host_gateway_id,
      is_own_gateway: Boolean(cmd.mark_own_fleet),
      status: "in",
    })),
    working: false,
    blocked: false,
    last_message_preview: "Group created",
    last_message_date: Math.floor(Date.now() / 1000),
    unread_count: 0,
    waiting_count: 0,
    is_pinned: false,
    is_archived: false,
    latest_seq: 0,
  };
  return { roomId, conv };
}

export function createDefaultCallRing(
  snapshot: AppStateSnapshot,
  gatewayId?: string,
  overrides?: Partial<CallRing>,
): CallRing {
  const preferredConv =
    snapshot.conversations.find((c) =>
      gatewayId ? c.gateway_id === gatewayId && c.kind === "direct" : c.id === snapshot.open_conversation_id,
    ) ??
    snapshot.conversations.find((c) => (gatewayId ? c.gateway_id === gatewayId : c.kind === "direct")) ??
    snapshot.conversations[0];
  const resolvedGwId =
    overrides?.gateway_id ?? gatewayId ?? preferredConv?.gateway_id ?? snapshot.gateways[0]?.gateway_id ?? "atlas";
  const now = Math.floor(Date.now() / 1000);
  const sessionId = overrides?.session_id ?? preferredConv?.session_id ?? "sess-main";

  return {
    call_id: `ring-${now}-${Math.floor(Math.random() * 1000)}`,
    gateway_id: resolvedGwId,
    profile: preferredConv?.profile ?? "default",
    title: preferredConv?.title ?? resolvedGwId,
    reason: "Requesting voice handoff on active workspace check",
    session_ids: sessionId ? [sessionId] : [],
    session_id: sessionId,
    conversation_id: preferredConv?.id ?? null,
    age_s: 2,
    created_at: now,
    expires_at: now + 45,
    status: "ringing",
    state: "ringing",
    ...overrides,
  };
}
