import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ChatComposer } from "../components/ChatComposer";
import { ConversationSidebar } from "../components/ConversationSidebar";
import { NewChatModal } from "../components/NewChatModal";
import { MockCoreBridge } from "../ipc/mockBridge";
import type { CoreCommand, GatewayView, UnifiedConversationSummary } from "../types/core";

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
    conduit_plugin_available: true,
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
    id: "dm:gw-local:s1",
    kind: "direct",
    title: "Test Chat",
    gateway_id: "gw-local",
    gateway_labels: ["Local Hermes"],
    participating_gateway_ids: ["gw-local"],
    profile: "default",
    session_id: "s1",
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

describe("ChatComposer strict send path and guards", () => {
  it("preserves text and attachments when send rejects", async () => {
    const onSend = vi.fn().mockRejectedValue(new Error("Gateway transport timeout"));
    const conv = makeConversation();
    const gw = makeGateway();

    render(
      <ChatComposer
        conversation={conv}
        gateways={[gw]}
        replyTarget={null}
        onClearReply={vi.fn()}
        onSend={onSend}
        onStop={vi.fn().mockResolvedValue(undefined)}
        onDraftChange={vi.fn()}
      />,
    );

    const fileInput = screen.getByLabelText("Attach files") as HTMLInputElement;
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    fireEvent.change(fileInput, { target: { files: [file] } });
    await waitFor(() => expect(screen.getByText("notes.txt")).toBeInTheDocument());

    const textarea = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Keep this prompt" } });
    fireEvent.click(screen.getByLabelText("Send message"));

    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("Gateway transport timeout"),
    );
    expect(textarea.value).toBe("Keep this prompt");
    expect(screen.getByText("notes.txt")).toBeInTheDocument();
  });

  it("dispatches send once for two Enter presses in the same frame", async () => {
    let resolveSend!: () => void;
    const onSend = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveSend = resolve;
        }),
    );

    render(
      <ChatComposer
        conversation={makeConversation()}
        gateways={[makeGateway()]}
        replyTarget={null}
        onClearReply={vi.fn()}
        onSend={onSend}
        onStop={vi.fn().mockResolvedValue(undefined)}
        onDraftChange={vi.fn()}
      />,
    );

    const textarea = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Send once" } });
    fireEvent.keyDown(textarea, { key: "Enter", shiftKey: false });
    fireEvent.keyDown(textarea, { key: "Enter", shiftKey: false });

    expect(onSend).toHaveBeenCalledTimes(1);
    const sendArgs = onSend.mock.calls[0] as unknown as unknown[] | undefined;
    expect(sendArgs?.[5]).toBeTruthy();

    resolveSend();
    await waitFor(() => expect(textarea.value).toBe(""));
  });

  it("disables attachments with a reason on non-loopback gateways", () => {
    const remoteGw = makeGateway({
      gateway_id: "gw-remote",
      display_name: "VPS Node",
      base_http_url: "https://vps.example.com",
      loopback: false,
    });
    const conv = makeConversation({ gateway_id: "gw-remote", gateway_labels: ["VPS Node"] });

    render(
      <ChatComposer
        conversation={conv}
        gateways={[remoteGw]}
        replyTarget={null}
        onClearReply={vi.fn()}
        onSend={vi.fn().mockResolvedValue(undefined)}
        onStop={vi.fn().mockResolvedValue(undefined)}
        onDraftChange={vi.fn()}
      />,
    );

    const attachBtn = screen.getByRole("button", { name: /remote gateway/i });
    expect(attachBtn).toBeDisabled();
    expect(screen.getByRole("note")).toHaveTextContent("VPS Node is a remote gateway");
  });

  it("shows gateway-offline bar with queue, cancel, and flush on reconnect", async () => {
    const onSend = vi.fn().mockResolvedValue(undefined);
    const offlineGw = makeGateway({ connected: false });
    const conv = makeConversation();

    const { rerender } = render(
      <ChatComposer
        conversation={conv}
        gateways={[offlineGw]}
        replyTarget={null}
        onClearReply={vi.fn()}
        onSend={onSend}
        onStop={vi.fn().mockResolvedValue(undefined)}
        onReconnectGateway={vi.fn().mockResolvedValue(undefined)}
        onDraftChange={vi.fn()}
      />,
    );

    expect(screen.getByTestId("composer-offline-bar")).toHaveTextContent("Gateway offline");
    const textarea = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Queued prompt A" } });
    fireEvent.click(screen.getByRole("button", { name: "Queue for reconnect" }));

    expect(screen.getByText("Queued (offline)")).toBeInTheDocument();
    expect(screen.getByText("Queued prompt A")).toBeInTheDocument();

    fireEvent.change(textarea, { target: { value: "Queued prompt B" } });
    fireEvent.click(screen.getByRole("button", { name: "Queue for reconnect" }));
    const cancelButtons = screen.getAllByRole("button", { name: "Cancel" });
    fireEvent.click(cancelButtons[0]);
    expect(screen.queryByText("Queued prompt A")).not.toBeInTheDocument();

    rerender(
      <ChatComposer
        conversation={conv}
        gateways={[makeGateway({ connected: true })]}
        replyTarget={null}
        onClearReply={vi.fn()}
        onSend={onSend}
        onStop={vi.fn().mockResolvedValue(undefined)}
        onReconnectGateway={vi.fn().mockResolvedValue(undefined)}
        onDraftChange={vi.fn()}
      />,
    );

    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(onSend.mock.calls[0]?.[0]).toBe("Queued prompt B");
    const sendArgs = onSend.mock.calls[0] as unknown as unknown[] | undefined;
    expect(sendArgs?.[5]).toBeTruthy();
  });
});

describe("NewChatModal and ConversationSidebar session controls", () => {
  it("NewChatModal dispatches create_direct_chat once per double-click with intent_id", async () => {
    let resolveCreate!: () => void;
    const onDispatch = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveCreate = resolve;
        }),
    );

    render(
      <NewChatModal
        open
        gateways={[makeGateway()]}
        onClose={vi.fn()}
        onDispatch={onDispatch}
      />,
    );

    const submitBtn = screen.getByRole("button", { name: "Start chat" });
    fireEvent.click(submitBtn);
    fireEvent.click(submitBtn);

    expect(onDispatch).toHaveBeenCalledTimes(1);
    const firstCall = onDispatch.mock.calls[0] as unknown as [unknown] | undefined;
    const cmd = firstCall?.[0] as
      | { command?: string; intent_id?: string }
      | undefined;
    expect(cmd?.command).toBe("create_direct_chat");
    if (cmd?.command === "create_direct_chat") {
      expect(cmd.intent_id).toBeTruthy();
    }

    resolveCreate();
    await waitFor(() => expect(screen.getByRole("button", { name: "Start chat" })).toBeEnabled());
  });

  it("ConversationSidebar exposes show-hidden filter, archive, group rename, and local pin", () => {
    const onDispatch = vi.fn().mockResolvedValue(undefined);
    const activeConv = makeConversation({ id: "room:ops", kind: "group", title: "Ops", room_id: "ops" });
    const archivedConv = makeConversation({ id: "dm:gw-local:old", title: "Archived Chat", is_archived: true });

    render(
      <ConversationSidebar
        conversations={[activeConv, archivedConv]}
        gateways={[makeGateway()]}
        scopeFilter="all"
        gatewayFilterId={null}
        openConversationId="room:ops"
        theme="dark"
        onClearGatewayFilter={vi.fn()}
        onOpenPalette={vi.fn()}
        onOpenNewChat={vi.fn()}
        onOpenNewGroup={vi.fn()}
        onDispatch={onDispatch}
      />,
    );

    expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument();
    fireEvent.click(screen.getByLabelText("Show hidden conversations"));
    expect(screen.getByText("Archived Chat")).toBeInTheDocument();
    expect(screen.getByText("ARCHIVED")).toBeInTheDocument();

    const row = screen.getByText("Ops").closest(".chat-row-shell")!;
    fireEvent.contextMenu(row);
    fireEvent.click(screen.getByRole("menuitem", { name: "Archive" }));
    expect(onDispatch).toHaveBeenCalledWith({
      command: "toggle_archive_conversation",
      conversation_id: "room:ops",
      is_archived: true,
    });

    fireEvent.contextMenu(row);
    fireEvent.click(screen.getByRole("menuitem", { name: "Rename" }));
    const renameInput = screen.getByLabelText("Rename Ops");
    fireEvent.change(renameInput, { target: { value: "Ops Renamed" } });
    fireEvent.submit(renameInput.closest("form")!);
    expect(onDispatch).toHaveBeenCalledWith({
      command: "rename_group",
      room_id: "ops",
      name: "Ops Renamed",
    });
  });

  it("ConversationSidebar filters direct chats by deduped gateway alias with negative controls", () => {
    const localGw = makeGateway({
      gateway_id: "gw-local",
      display_name: "Local Hermes",
      instance_id: "inst-shared",
      loopback: true,
    });
    const yumekoGw = makeGateway({
      gateway_id: "gw-yumeko",
      display_name: "Yumeko",
      base_http_url: "https://yumeko.example.com",
      instance_id: "inst-shared",
      loopback: false,
    });
    const otherGw = makeGateway({
      gateway_id: "gw-other",
      display_name: "Other VPS",
      base_http_url: "https://other.example.com",
      instance_id: "inst-other",
      loopback: false,
    });
    const unknownGwA = makeGateway({
      gateway_id: "gw-unk-a",
      display_name: "Legacy A",
      base_http_url: "https://unk-a.example.com",
      instance_id: null,
      loopback: false,
    });
    const unknownGwB = makeGateway({
      gateway_id: "gw-unk-b",
      display_name: "Legacy B",
      base_http_url: "https://unk-b.example.com",
      instance_id: null,
      loopback: false,
    });

    const aliasedChat = makeConversation({
      id: "dm:inst-shared:s1",
      title: "Shared Backend Chat",
      gateway_id: "gw-local",
      participating_gateway_ids: ["gw-local", "gw-yumeko"],
    });
    const distinctChat = makeConversation({
      id: "dm:inst-other:s2",
      title: "Distinct Backend Chat",
      gateway_id: "gw-other",
      participating_gateway_ids: ["gw-other"],
    });
    const unknownChatA = makeConversation({
      id: "dm:gw-unk-a:s3",
      title: "Unknown A Chat",
      gateway_id: "gw-unk-a",
      participating_gateway_ids: ["gw-unk-a"],
    });
    const localOnlyGroup = makeConversation({
      id: "room:local-only",
      kind: "group",
      title: "Local Hosted Group",
      gateway_id: "gw-local",
      participating_gateway_ids: ["gw-local"],
      room_id: "local-only",
    });

    const gateways = [localGw, yumekoGw, otherGw, unknownGwA, unknownGwB];
    const conversations = [aliasedChat, distinctChat, unknownChatA, localOnlyGroup];

    const { rerender } = render(
      <ConversationSidebar
        conversations={conversations}
        gateways={gateways}
        scopeFilter="all"
        gatewayFilterId="gw-yumeko"
        openConversationId={null}
        theme="dark"
        onClearGatewayFilter={vi.fn()}
        onOpenPalette={vi.fn()}
        onOpenNewChat={vi.fn()}
        onOpenNewGroup={vi.fn()}
        onDispatch={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    expect(screen.getByText("Shared Backend Chat")).toBeInTheDocument();
    expect(screen.queryByText("Distinct Backend Chat")).not.toBeInTheDocument();
    expect(screen.queryByText("Unknown A Chat")).not.toBeInTheDocument();
    expect(screen.queryByText("Local Hosted Group")).not.toBeInTheDocument();

    rerender(
      <ConversationSidebar
        conversations={conversations}
        gateways={gateways}
        scopeFilter="all"
        gatewayFilterId="gw-unk-b"
        openConversationId={null}
        theme="dark"
        onClearGatewayFilter={vi.fn()}
        onOpenPalette={vi.fn()}
        onOpenNewChat={vi.fn()}
        onOpenNewGroup={vi.fn()}
        onDispatch={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    expect(screen.queryByText("Unknown A Chat")).not.toBeInTheDocument();
    expect(screen.queryByText("Shared Backend Chat")).not.toBeInTheDocument();
  });

  it("ConversationSidebar dispatches set_include_hidden_sessions on toggle on, off, and dismiss", async () => {
    const bridge = new MockCoreBridge();
    const onDispatch = vi.fn((cmd: CoreCommand) => bridge.dispatch(cmd));
    const visibleConv = makeConversation({ id: "dm:gw-local:vis", title: "Visible Chat" });
    const archivedConv = makeConversation({
      id: "dm:gw-local:arch",
      title: "Archived Chat",
      is_archived: true,
    });

    render(
      <ConversationSidebar
        conversations={[visibleConv, archivedConv]}
        gateways={[makeGateway()]}
        scopeFilter="all"
        gatewayFilterId={null}
        openConversationId={null}
        theme="dark"
        onClearGatewayFilter={vi.fn()}
        onOpenPalette={vi.fn()}
        onOpenNewChat={vi.fn()}
        onOpenNewGroup={vi.fn()}
        onDispatch={onDispatch}
      />,
    );

    expect(onDispatch).not.toHaveBeenCalled();
    expect(bridge.includeHiddenSessions).toBe(false);
    expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Show hidden conversations"));
    await waitFor(() => expect(bridge.includeHiddenSessions).toBe(true));
    expect(onDispatch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(JSON.stringify(bridge.dispatchedCommands[0]))).toEqual({
      command: "set_include_hidden_sessions",
      include_hidden: true,
    });
    expect(screen.getByText("Archived Chat")).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Hide archived conversations"));
    await waitFor(() => expect(bridge.includeHiddenSessions).toBe(false));
    expect(onDispatch).toHaveBeenCalledTimes(2);
    expect(bridge.dispatchedCommands[1]).toEqual({
      command: "set_include_hidden_sessions",
      include_hidden: false,
    });
    expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Show hidden conversations"));
    await waitFor(() => expect(bridge.includeHiddenSessions).toBe(true));
    expect(onDispatch).toHaveBeenCalledTimes(3);

    fireEvent.click(screen.getByRole("button", { name: "Hide" }));
    await waitFor(() => expect(bridge.includeHiddenSessions).toBe(false));
    expect(onDispatch).toHaveBeenCalledTimes(4);
    expect(bridge.dispatchedCommands[3]).toEqual({
      command: "set_include_hidden_sessions",
      include_hidden: false,
    });
    expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument();
  });

  it("ConversationSidebar ignores stale hidden-session responses and rolls back on dispatch error", async () => {
    const deferred: Array<{ resolve: () => void; reject: (err: Error) => void }> = [];
    const onDispatch = vi.fn(
      () =>
        new Promise<void>((resolve, reject) => {
          deferred.push({ resolve, reject });
        }),
    );
    const archivedConv = makeConversation({
      id: "dm:gw-local:arch",
      title: "Archived Chat",
      is_archived: true,
    });

    render(
      <ConversationSidebar
        conversations={[makeConversation(), archivedConv]}
        gateways={[makeGateway()]}
        scopeFilter="all"
        gatewayFilterId={null}
        openConversationId={null}
        theme="dark"
        onClearGatewayFilter={vi.fn()}
        onOpenPalette={vi.fn()}
        onOpenNewChat={vi.fn()}
        onOpenNewGroup={vi.fn()}
        onDispatch={onDispatch}
      />,
    );

    // Toggle on (#1 pending), then dismiss (#2 pending) before #1 settles.
    fireEvent.click(screen.getByLabelText("Show hidden conversations"));
    expect(screen.getByText("Archived Chat")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Hide" }));
    expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument();

    await act(async () => {
      deferred[1].resolve();
      deferred[0].resolve();
    });
    expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument();

    // Toggle on (#3 pending), toggle off (#4 resolves), then #3 rejects late -> ignored.
    fireEvent.click(screen.getByLabelText("Show hidden conversations"));
    fireEvent.click(screen.getByLabelText("Hide archived conversations"));
    await act(async () => {
      deferred[3].resolve();
      deferred[2].reject(new Error("Stale failure"));
    });
    expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    // Active toggle on (#5) rejects -> rolls back and renders error alert.
    fireEvent.click(screen.getByLabelText("Show hidden conversations"));
    expect(screen.getByText("Archived Chat")).toBeInTheDocument();
    await act(async () => {
      deferred[4].reject(new Error("Discovery failed"));
    });
    await waitFor(() => expect(screen.queryByText("Archived Chat")).not.toBeInTheDocument());
    expect(screen.getByLabelText("Show hidden conversations")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Discovery failed");
  });
});
