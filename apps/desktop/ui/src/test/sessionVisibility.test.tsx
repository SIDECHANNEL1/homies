import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../App";
import type { CoreBridge } from "../ipc/bridge";
import { MockCoreBridge } from "../ipc/mockBridge";
import type {
  AppStateSnapshot,
  CoreCommand,
  CoreEvent,
  GatewayView,
  UnifiedConversationSummary,
} from "../types/core";

afterEach(cleanup);

function makeGateway(overrides: Partial<GatewayView> = {}): GatewayView {
  return {
    gateway_id: "gw-local",
    display_name: "Local Hermes",
    base_http_url: "http://127.0.0.1:9120",
    auth_mode: "token",
    enabled: true,
    connected: true,
    connecting: false,
    loopback: true,
    conduit_plugin_available: false,
    rooms_supported: true,
    rooms_setup_ready: true,
    identity_words: [],
    profiles: [{ name: "default", display_name: "Default", active: true }],
    seatable_profiles: ["default"],
    links: [],
    direct_chat_count: 1,
    group_count: 0,
    waiting_count: 0,
    ...overrides,
  };
}

function makeConversation(
  overrides: Partial<UnifiedConversationSummary> = {},
): UnifiedConversationSummary {
  return {
    id: "dm:gw-local:vis-1",
    kind: "direct",
    title: "Visible Chat",
    gateway_id: "gw-local",
    gateway_labels: ["Local Hermes"],
    participating_gateway_ids: ["gw-local"],
    profile: "default",
    session_id: "vis-1",
    is_own_fleet: true,
    member_count: 1,
    members: [],
    working: false,
    blocked: false,
    unread_count: 0,
    waiting_count: 0,
    is_pinned: false,
    is_archived: false,
    latest_seq: 1,
    ...overrides,
  };
}

function makeInitialSnapshot(): AppStateSnapshot {
  const gw = makeGateway();
  const visible = makeConversation();
  const archived = makeConversation({
    id: "dm:gw-local:arch-1",
    title: "Archived Chat",
    session_id: "arch-1",
    is_archived: true,
  });
  const group = makeConversation({
    id: "room:ops",
    kind: "group",
    title: "Ops Group",
    room_id: "ops",
    session_id: null,
  });
  return {
    locked: false,
    gateways: [gw],
    conversations: [visible, archived, group],
    open_conversation_id: visible.id,
    open_messages: [],
    open_has_more: false,
    open_streaming_thinking: "",
    open_streaming_text: "",
    open_tool_events: [],
    open_subagents: [],
    waiting_items: [],
    group_creation: { in_progress: false, step: "Idle" },
    health: {
      connected_gateways: 1,
      total_gateways: 1,
      active_groups: 1,
      pending_waiting: 0,
    },
    salvaged_from_corruption: false,
  };
}

interface Deferred {
  command: CoreCommand;
  resolve: () => void;
  reject: (err: Error) => void;
}

class ControllableBridge implements CoreBridge {
  public readonly inner: MockCoreBridge;
  private readonly listeners = new Set<(event: CoreEvent) => void>();
  private readonly hiddenSession = makeConversation({
    id: "dm:gw-local:hid-1",
    title: "Gateway Hidden Session",
    session_id: "hid-1",
    is_archived: false,
  });
  public interceptCommand: ((command: CoreCommand) => Promise<void> | null) | null = null;

  constructor(initial: AppStateSnapshot = makeInitialSnapshot()) {
    this.inner = new MockCoreBridge(initial);
    this.inner.subscribe((ev) => {
      if (ev.event === "state_updated") {
        this.emit({ event: "state_updated", snapshot: this.projectSnapshot(ev.snapshot) });
        return;
      }
      this.emit(ev);
    });
  }

  private projectSnapshot(raw: AppStateSnapshot): AppStateSnapshot {
    const snap = structuredClone(raw);
    const withoutHidden = snap.conversations.filter((c) => c.id !== this.hiddenSession.id);
    snap.conversations = this.inner.includeHiddenSessions
      ? [...withoutHidden, structuredClone(this.hiddenSession)]
      : withoutHidden;
    return snap;
  }

  private emit(event: CoreEvent): void {
    for (const listener of this.listeners) {
      listener(structuredClone(event));
    }
  }

  async getSnapshot(): Promise<AppStateSnapshot> {
    return this.projectSnapshot(await this.inner.getSnapshot());
  }

  subscribe(listener: (event: CoreEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  async dispatch(command: CoreCommand): Promise<void> {
    if (this.interceptCommand) {
      const custom = this.interceptCommand(command);
      if (custom !== null) {
        return custom;
      }
    }
    return this.inner.dispatch(command);
  }
}

describe("App hidden-session visibility routing and late-error safety", () => {
  it("routes set_include_hidden_sessions through dispatchStrict so active IPC failures roll back sidebar state", async () => {
    const bridge = new ControllableBridge();
    bridge.interceptCommand = (cmd) => {
      if (cmd.command === "set_include_hidden_sessions" && cmd.include_hidden) {
        return Promise.reject(new Error("Gateway visibility RPC failed"));
      }
      return null;
    };

    render(<App bridge={bridge} floatingConversationId={null} />);
    const sidebar = await screen.findByLabelText("Conversations");

    expect(within(sidebar).getByText("Visible Chat")).toBeInTheDocument();
    expect(within(sidebar).queryByText("Archived Chat")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Gateway Hidden Session")).not.toBeInTheDocument();

    fireEvent.click(within(sidebar).getByLabelText("Show hidden conversations"));

    await waitFor(() =>
      expect(within(sidebar).getByRole("alert")).toHaveTextContent(
        "Gateway visibility RPC failed",
      ),
    );
    expect(within(sidebar).getByLabelText("Show hidden conversations")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(within(sidebar).queryByText("Archived Chat")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Showing hidden & archived")).not.toBeInTheDocument();

    // Let enable succeed, then fail the active disable request and verify rollback to true.
    bridge.interceptCommand = (cmd) => {
      if (cmd.command === "set_include_hidden_sessions" && !cmd.include_hidden) {
        return Promise.reject(new Error("Disable hidden sessions failed"));
      }
      return null;
    };

    fireEvent.click(within(sidebar).getByLabelText("Show hidden conversations"));
    await waitFor(() =>
      expect(within(sidebar).getByText("Gateway Hidden Session")).toBeInTheDocument(),
    );
    expect(within(sidebar).getByText("Archived Chat")).toBeInTheDocument();

    fireEvent.click(within(sidebar).getByRole("button", { name: "Hide" }));
    await waitFor(() =>
      expect(within(sidebar).getByRole("alert")).toHaveTextContent(
        "Disable hidden sessions failed",
      ),
    );
    expect(within(sidebar).getByLabelText("Hide archived conversations")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(within(sidebar).getByText("Archived Chat")).toBeInTheDocument();
    expect(within(sidebar).getByText("Gateway Hidden Session")).toBeInTheDocument();
  });

  it("preserves non-throwing dispatch for other sidebar and shell commands", async () => {
    const bridge = new ControllableBridge();
    bridge.interceptCommand = (cmd) => {
      if (
        cmd.command === "open_conversation" ||
        cmd.command === "toggle_pin_conversation" ||
        cmd.command === "toggle_archive_conversation" ||
        cmd.command === "rename_group"
      ) {
        return Promise.reject(new Error(`Non-strict failure: ${cmd.command}`));
      }
      return null;
    };

    render(<App bridge={bridge} floatingConversationId={null} />);
    const sidebar = await screen.findByLabelText("Conversations");
    const timeline = screen.getByRole("region", { name: "Chat Timeline" });

    fireEvent.click(within(sidebar).getByText("Ops Group"));
    await waitFor(() =>
      expect(within(timeline).getByRole("alert")).toHaveTextContent(
        "Non-strict failure: open_conversation",
      ),
    );
    expect(within(sidebar).queryByRole("alert")).not.toBeInTheDocument();

    const opsRow = within(sidebar).getByText("Ops Group").closest(".chat-row-shell")!;
    fireEvent.contextMenu(opsRow);
    fireEvent.click(within(sidebar).getByRole("menuitem", { name: "Pin" }));
    await waitFor(() =>
      expect(within(timeline).getByRole("alert")).toHaveTextContent(
        "Non-strict failure: toggle_pin_conversation",
      ),
    );
    expect(within(sidebar).queryByRole("alert")).not.toBeInTheDocument();

    fireEvent.contextMenu(opsRow);
    fireEvent.click(within(sidebar).getByRole("menuitem", { name: "Archive" }));
    await waitFor(() =>
      expect(within(timeline).getByRole("alert")).toHaveTextContent(
        "Non-strict failure: toggle_archive_conversation",
      ),
    );
    expect(within(sidebar).queryByRole("alert")).not.toBeInTheDocument();

    // Successful open_conversation still clears the timeline bannerError via store.dispatch.
    bridge.interceptCommand = null;
    fireEvent.click(within(sidebar).getByText("Ops Group"));
    await waitFor(() => expect(within(timeline).queryByRole("alert")).not.toBeInTheDocument());
  });

  it("avoids stale visibility and stale alerts on late out-of-order errors and completions", async () => {
    const bridge = new ControllableBridge();
    const queue: Deferred[] = [];
    bridge.interceptCommand = (command) => {
      if (command.command !== "set_include_hidden_sessions") return null;
      return new Promise<void>((resolve, reject) => {
        queue.push({ command, resolve, reject });
      });
    };

    render(<App bridge={bridge} floatingConversationId={null} />);
    const sidebar = await screen.findByLabelText("Conversations");
    const timeline = screen.getByRole("region", { name: "Chat Timeline" });

    // 1. Toggle ON (#0 pending) -> Hide (#1 resolves) -> #0 rejects late: stays hidden, no alert anywhere.
    fireEvent.click(within(sidebar).getByLabelText("Show hidden conversations"));
    expect(within(sidebar).getByText("Archived Chat")).toBeInTheDocument();
    fireEvent.click(within(sidebar).getByRole("button", { name: "Hide" }));
    expect(within(sidebar).queryByText("Archived Chat")).not.toBeInTheDocument();

    await act(async () => {
      await bridge.inner.dispatch(queue[1].command);
      queue[1].resolve();
    });
    await act(async () => {
      queue[0].reject(new Error("Stale enable error"));
    });

    expect(within(sidebar).queryByText("Archived Chat")).not.toBeInTheDocument();
    expect(within(sidebar).queryByText("Gateway Hidden Session")).not.toBeInTheDocument();
    expect(within(sidebar).queryByRole("alert")).not.toBeInTheDocument();
    expect(within(timeline).queryByRole("alert")).not.toBeInTheDocument();

    // 2. Toggle ON (#2 pending) -> Hide (#3 rejects first) -> #2 resolves late -> next failed ON (#4) must still roll back to false.
    fireEvent.click(within(sidebar).getByLabelText("Show hidden conversations"));
    fireEvent.click(within(sidebar).getByRole("button", { name: "Hide" }));

    await act(async () => {
      queue[3].reject(new Error("Active hide error"));
    });
    await waitFor(() =>
      expect(within(sidebar).getByRole("alert")).toHaveTextContent("Active hide error"),
    );
    expect(within(sidebar).getByLabelText("Show hidden conversations")).toHaveAttribute(
      "aria-pressed",
      "false",
    );

    await act(async () => {
      queue[2].resolve();
    });
    expect(within(sidebar).getByLabelText("Show hidden conversations")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(within(sidebar).queryByText("Archived Chat")).not.toBeInTheDocument();

    fireEvent.click(within(sidebar).getByLabelText("Show hidden conversations"));
    await act(async () => {
      queue[4].reject(new Error("Fresh enable failure"));
    });
    await waitFor(() =>
      expect(within(sidebar).getByRole("alert")).toHaveTextContent("Fresh enable failure"),
    );
    expect(within(sidebar).getByLabelText("Show hidden conversations")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(within(sidebar).queryByText("Archived Chat")).not.toBeInTheDocument();

    // 3. Enabled (#5 resolves) -> Hide (#6 pending) -> Show (#7 resolves) -> #6 rejects late: stays enabled without alert.
    fireEvent.click(within(sidebar).getByLabelText("Show hidden conversations"));
    await act(async () => {
      await bridge.inner.dispatch(queue[5].command);
      queue[5].resolve();
    });
    await waitFor(() =>
      expect(within(sidebar).getByText("Gateway Hidden Session")).toBeInTheDocument(),
    );

    fireEvent.click(within(sidebar).getByRole("button", { name: "Hide" }));
    fireEvent.click(within(sidebar).getByLabelText("Show hidden conversations"));
    await act(async () => {
      await bridge.inner.dispatch(queue[7].command);
      queue[7].resolve();
    });
    await act(async () => {
      queue[6].reject(new Error("Stale hide error"));
    });

    expect(within(sidebar).getByLabelText("Hide archived conversations")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(within(sidebar).getByText("Archived Chat")).toBeInTheDocument();
    expect(within(sidebar).getByText("Gateway Hidden Session")).toBeInTheDocument();
    expect(within(sidebar).queryByRole("alert")).not.toBeInTheDocument();
    expect(within(timeline).queryByRole("alert")).not.toBeInTheDocument();
  });
});
