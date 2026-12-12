import type {
  AppStateSnapshot,
  CallRing,
  CoreCommand,
  CoreEvent,
  IdentityFileId,
  IdentityFileReadResult,
  IdentityFileWriteResult,
  UnifiedMessage,
} from "../types/core";
import type { CoreBridge } from "./bridge";
import { createInitialMockData } from "./mockData";
import { MockIdentityStore } from "./mockIdentity";
import {
  applyMockSendMessage,
  applyMockSessionConfig,
  applyPersonaUpdate,
  createDefaultCallRing,
  createImportedYumekoGateway,
  createMockDirectSummary,
  createMockGroupSummary,
  createOlderMockMessages,
  createRegisteredGateway,
} from "./mockHelpers";

export class MockCoreBridge implements CoreBridge {
  private snapshot: AppStateSnapshot;
  private messagesByConv: Record<string, UnifiedMessage[]>;
  private listeners = new Set<(event: CoreEvent) => void>();
  private pendingRingsByGateway: Record<string, CallRing[]> = {};
  public readonly dispatchedCommands: CoreCommand[] = [];
  public readonly identityStore = new MockIdentityStore();
  public includeHiddenSessions = false;
  private seenIntentIds = new Set<string>();
  private seq = 100;

  constructor(initial?: AppStateSnapshot) {
    const bundle = createInitialMockData();
    this.snapshot = initial ? structuredClone(initial) : bundle.snapshot;
    this.messagesByConv = bundle.messagesByConv;
    if (!initial && this.snapshot.open_conversation_id) {
      this.snapshot.open_messages = this.messagesByConv[this.snapshot.open_conversation_id] ?? [];
    }
  }

  async getSnapshot(): Promise<AppStateSnapshot> {
    return structuredClone(this.snapshot);
  }

  async readIdentityFile(gwId: string, profile: string, file: IdentityFileId): Promise<IdentityFileReadResult> {
    return this.identityStore.readFile(this.snapshot, gwId, profile, file);
  }

  async writeIdentityFile(
    gwId: string,
    profile: string,
    file: IdentityFileId,
    content: string,
  ): Promise<IdentityFileWriteResult> {
    return this.identityStore.writeFile(this.snapshot, () => this.emitState(), gwId, profile, file, content);
  }

  subscribe(listener: (event: CoreEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  private emit(event: CoreEvent): void {
    for (const listener of this.listeners) {
      listener(structuredClone(event));
    }
  }

  public queueSimulatedRing(gatewayId?: string, overrides?: Partial<CallRing>): CallRing {
    const ring = createDefaultCallRing(this.snapshot, gatewayId, overrides);
    const gwId = ring.gateway_id ?? "m1n1";
    const list = this.pendingRingsByGateway[gwId] ?? [];
    this.pendingRingsByGateway[gwId] = [...list.filter((r) => r.call_id !== ring.call_id), ring];
    return ring;
  }

  public simulateIncomingCall(overrides?: Partial<CallRing>): CallRing {
    const ring = this.queueSimulatedRing(overrides?.gateway_id ?? undefined, overrides);
    const gwId = ring.gateway_id ?? "m1n1";
    this.emit({
      event: "call_rings_received",
      gateway_id: gwId,
      rings: [ring],
      now: Math.floor(Date.now() / 1000),
      paired: true,
    });
    return ring;
  }

  private emitState(): void {
    const openId = this.snapshot.open_conversation_id ?? null;
    this.snapshot.open_messages = openId ? (this.messagesByConv[openId] ?? []) : [];
    this.snapshot.health.connected_gateways = this.snapshot.gateways.filter((g) => g.connected).length;
    this.snapshot.health.total_gateways = this.snapshot.gateways.length;
    this.snapshot.health.active_groups = this.snapshot.conversations.filter(
      (c) => c.kind === "group",
    ).length;
    this.snapshot.health.pending_waiting = this.snapshot.waiting_items.length;
    this.emit({ event: "state_updated", snapshot: this.snapshot });
  }

  async dispatch(command: CoreCommand): Promise<void> {
    this.dispatchedCommands.push(structuredClone(command));
    if (this.snapshot.locked && command.command !== "unlock_with_passcode") {
      throw new Error("Homies is locked");
    }

    switch (command.command) {
      case "lock_app":
        this.snapshot.locked = true;
        this.emitState();
        return;
      case "unlock_with_passcode":
        this.snapshot.locked = false;
        this.emitState();
        return;
      case "set_passcode":
        this.emitState();
        return;
      case "register_gateway": {
        const gw = createRegisteredGateway(command.endpoint);
        const idx = this.snapshot.gateways.findIndex((g) => g.gateway_id === gw.gateway_id);
        if (idx >= 0) this.snapshot.gateways[idx] = gw;
        else this.snapshot.gateways.push(gw);
        this.emitState();
        return;
      }
      case "import_conduit_uri": {
        const parsed = new URL(command.uri.replace("conduit://", "https://"));
        const target = parsed.searchParams.get("url") ?? "https://node.example";
        const username = parsed.searchParams.get("username");
        const id = command.gateway_id?.trim() || "imported-gw";
        await this.dispatch({
          command: "register_gateway",
          endpoint: {
            id,
            display_name: command.display_name?.trim() || id,
            base_http_url: target,
            enabled: true,
            auth_mode: username ? "password" : "auto",
            username,
          },
          secret: parsed.searchParams.get("password") ?? "",
        });
        return;
      }
      case "remove_gateway":
        this.snapshot.gateways = this.snapshot.gateways.filter(
          (g) => g.gateway_id !== command.gateway_id,
        );
        this.emitState();
        return;
      case "connect_gateway":
      case "disconnect_gateway":
        this.snapshot.gateways = this.snapshot.gateways.map((g) =>
          g.gateway_id === command.gateway_id
            ? { ...g, connected: command.command === "connect_gateway" }
            : g,
        );
        this.emitState();
        return;
      case "set_include_hidden_sessions":
        this.includeHiddenSessions = command.include_hidden;
        this.emitState();
        return;
      case "auto_import_local": {
        if (!this.snapshot.gateways.some((g) => g.gateway_id === "yumeko")) {
          this.snapshot.gateways.push(createImportedYumekoGateway());
        }
        this.emitState();
        return;
      }
      case "update_gateway_secret": {
        this.snapshot.gateways = this.snapshot.gateways.map((g) =>
          g.gateway_id === command.gateway_id
            ? {
                ...g,
                enabled: true,
                connected: true,
                last_error: null,
                server_version: g.server_version ?? "0.24.0",
                authenticated_user: g.username ?? "local",
              }
            : g,
        );
        this.emitState();
        return;
      }
      case "open_conversation":
        this.snapshot.open_conversation_id = command.conversation_id;
        this.emitState();
        return;
      case "load_more_messages": {
        const existing = this.messagesByConv[command.conversation_id] ?? [];
        const older = createOlderMockMessages(
          command.conversation_id,
          existing,
          () => ++this.seq,
        );
        this.messagesByConv[command.conversation_id] = [...older, ...existing];
        this.snapshot.open_has_more = false;
        this.emitState();
        return;
      }
      case "stop_conversation":
        this.snapshot.conversations = this.snapshot.conversations.map((c) =>
          c.id === command.conversation_id
            ? { ...c, working: false, live_status_label: c.blocked ? "WAITING" : null }
            : c,
        );
        if (this.snapshot.open_conversation_id === command.conversation_id) {
          this.snapshot.open_streaming_thinking = "";
          this.snapshot.open_streaming_text = "";
        }
        this.emitState();
        return;
      case "create_direct_chat": {
        if (command.intent_id) {
          if (this.seenIntentIds.has(`create:${command.intent_id}`)) {
            return;
          }
          this.seenIntentIds.add(`create:${command.intent_id}`);
        }
        const conv = createMockDirectSummary(command, this.snapshot.gateways, ++this.seq);
        this.snapshot.conversations.unshift(conv);
        this.messagesByConv[conv.id] = [];
        this.snapshot.open_conversation_id = conv.id;
        this.emitState();
        return;
      }
      case "send_message": {
        if (command.intent_id) {
          if (this.seenIntentIds.has(`send:${command.intent_id}`)) return;
          this.seenIntentIds.add(`send:${command.intent_id}`);
        }
        applyMockSendMessage(this.snapshot, this.messagesByConv, command, ++this.seq);
        this.emitState();
        return;
      }
      case "retry_submission": {
        const list = this.messagesByConv[command.conversation_id] ?? [];
        this.messagesByConv[command.conversation_id] = list.map((m) =>
          m.submission_id === command.intent_id || m.id === command.intent_id
            ? { ...m, delivery_status: "delivered" }
            : m,
        );
        this.emitState();
        return;
      }
      case "cancel_queued_prompt": {
        const list = this.messagesByConv[command.conversation_id] ?? [];
        this.messagesByConv[command.conversation_id] = list.map((m) =>
          m.admission_id === command.admission_id ? { ...m, delivery_status: "cancelled" } : m,
        );
        this.emitState();
        return;
      }
      case "set_session_config":
        applyMockSessionConfig(this.snapshot, command);
        this.emitState();
        return;
      case "set_conversation_draft":
        this.snapshot.conversations = this.snapshot.conversations.map((c) =>
          c.id === command.conversation_id ? { ...c, draft_text: command.text || null } : c,
        );
        this.emitState();
        return;
      case "toggle_pin_conversation":
        this.snapshot.conversations = this.snapshot.conversations.map((c) =>
          c.id === command.conversation_id ? { ...c, is_pinned: command.is_pinned } : c,
        );
        this.emitState();
        return;
      case "toggle_archive_conversation":
        this.snapshot.conversations = this.snapshot.conversations.map((c) =>
          c.id === command.conversation_id ? { ...c, is_archived: command.is_archived } : c,
        );
        this.emitState();
        return;
      case "create_group": {
        const { roomId, conv } = createMockGroupSummary(command, ++this.seq);
        this.snapshot.conversations.unshift(conv);
        this.messagesByConv[conv.id] = [];
        this.snapshot.open_conversation_id = conv.id;
        this.snapshot.group_creation = {
          in_progress: false,
          step: "Ready",
          detail: `Group '${command.name}' is live`,
          error: null,
          created_room_id: roomId,
        };
        this.emitState();
        return;
      }
      case "rename_group":
        this.snapshot.conversations = this.snapshot.conversations.map((c) =>
          c.room_id === command.room_id ? { ...c, title: command.name } : c,
        );
        this.emitState();
        return;
      case "disband_group":
        this.snapshot.conversations = this.snapshot.conversations.filter(
          (c) => c.room_id !== command.room_id,
        );
        this.emitState();
        return;
      case "respond_waiting": {
        const target = this.snapshot.waiting_items.find((w) => w.id === command.item_id);
        this.snapshot.waiting_items = this.snapshot.waiting_items.filter(
          (w) => w.id !== command.item_id,
        );
        if (target?.conversation_id) {
          this.snapshot.conversations = this.snapshot.conversations.map((c) =>
            c.id === target.conversation_id
              ? {
                  ...c,
                  waiting_count: Math.max(0, c.waiting_count - 1),
                  blocked: Math.max(0, c.waiting_count - 1) > 0,
                  live_status_label: Math.max(0, c.waiting_count - 1) > 0 ? c.live_status_label : null,
                }
              : c,
          );
        }
        this.emitState();
        return;
      }
      case "tail_subagent":
        this.emit({
          event: "subagent_tail_received",
          gateway_id: command.gateway_id,
          subagent_id: command.subagent_id,
          tail: { lines: ["Running clippy checks", "All targets clean"] },
        });
        return;
      case "steer_subagent":
        this.snapshot.open_subagents = this.snapshot.open_subagents.map((sub) =>
          sub.id === command.subagent_id
            ? { ...sub, status: "running", tail_preview: `Steered: ${command.message}` }
            : sub,
        );
        this.emit({
          event: "subagent_tail_received",
          gateway_id: command.gateway_id,
          subagent_id: command.subagent_id,
          tail: { steered: command.message, status: "running" },
        });
        this.emit({
          event: "toast_notice",
          level: "info",
          message: `Steered subagent ${command.subagent_id}`,
        });
        this.emitState();
        return;
      case "interrupt_subagent":
        this.snapshot.open_subagents = this.snapshot.open_subagents.map((sub) =>
          sub.id === command.subagent_id
            ? { ...sub, status: "interrupted", tail_preview: "Interrupted by operator." }
            : sub,
        );
        this.emit({
          event: "toast_notice",
          level: "info",
          message: `Interrupted subagent ${command.subagent_id}`,
        });
        this.emitState();
        return;
      case "update_profile_persona":
        this.snapshot.gateways = applyPersonaUpdate(this.snapshot.gateways, command);
        this.emitState();
        return;
      case "poll_call_rings": {
        const now = Math.floor(Date.now() / 1000);
        const queued = this.pendingRingsByGateway[command.gateway_id] ?? [];
        const rings =
          typeof command.after === "number"
            ? queued.filter((r) => (r.created_at ?? now) >= command.after!)
            : queued;
        this.emit({
          event: "call_rings_received",
          gateway_id: command.gateway_id,
          rings,
          now,
          paired: true,
        });
        return;
      }
      case "answer_conduit_call":
        this.pendingRingsByGateway[command.gateway_id] = (
          this.pendingRingsByGateway[command.gateway_id] ?? []
        ).filter((r) => r.call_id !== command.call_id);
        this.emit({
          event: "call_state_changed",
          gateway_id: command.gateway_id,
          call_id: command.call_id,
          state: command.hold_s > 0 ? "active" : "ended",
        });
        return;
      case "decline_conduit_call":
        this.pendingRingsByGateway[command.gateway_id] = (
          this.pendingRingsByGateway[command.gateway_id] ?? []
        ).filter((r) => r.call_id !== command.call_id);
        this.emit({
          event: "call_state_changed",
          gateway_id: command.gateway_id,
          call_id: command.call_id,
          state: command.outcome || "declined",
        });
        return;
      case "request_conduit_call": {
        const conv = this.snapshot.conversations.find((c) => c.id === command.conversation_id);
        const gwId = conv?.gateway_id ?? this.snapshot.gateways[0]?.gateway_id ?? "m1n1";
        this.emit({
          event: "toast_notice",
          level: "info",
          message: `Calling ${conv?.title ?? gwId}`,
        });
        this.emit({
          event: "call_state_changed",
          gateway_id: gwId,
          call_id: `req-${++this.seq}`,
          state: "ringing",
        });
        return;
      }
      case "test_conduit_call":
        this.simulateIncomingCall({
          gateway_id: command.gateway_id,
          reason: "Test Conduit ring",
        });
        return;
      default:
        this.emitState();
    }
  }
}
