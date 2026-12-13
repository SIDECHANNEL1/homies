import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ChatComposer } from "../components/ChatComposer";
import { ConversationSidebar } from "../components/ConversationSidebar";
import { NewChatModal } from "../components/NewChatModal";
import type { GatewayView, UnifiedConversationSummary } from "../types/core";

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

  it("ConversationSidebar exposes show-hidden filter, archive, group rename, and merged mode switch", () => {
    const onDispatch = vi.fn().mockResolvedValue(undefined);
    const onSelectDirtyBoxTab = vi.fn();
    const activeConv = makeConversation({ id: "room:ops", kind: "group", title: "Ops", room_id: "ops" });
    const archivedConv = makeConversation({ id: "dm:gw-local:old", title: "Archived Chat", is_archived: true });

    render(
      <ConversationSidebar
        conversations={[activeConv, archivedConv]}
        gateways={[makeGateway()]}
        scopeFilter="dirty_box"
        dirtyBoxTab="chats"
        onSelectDirtyBoxTab={onSelectDirtyBoxTab}
        openConversationId="room:ops"
        theme="dark"
        onOpenPalette={vi.fn()}
        onOpenNewChat={vi.fn()}
        onOpenNewGroup={vi.fn()}
        onDispatch={onDispatch}
      />,
    );

    fireEvent.click(screen.getByRole("tab", { name: "Homies" }));
    expect(onSelectDirtyBoxTab).toHaveBeenCalledWith("homies");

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
});
