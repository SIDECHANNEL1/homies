import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../App";
import { MockCoreBridge } from "../ipc/mockBridge";
import { createInitialMockData } from "../ipc/mockData";
import type { CoreCommand } from "../types/core";

afterEach(() => {
  cleanup();
});

function createDeferred() {
  let resolve!: () => void;
  let reject!: (err: Error) => void;
  const promise = new Promise<void>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("Direct composition via Cmd/Ctrl+N (G2)", () => {
  it("supports both Cmd+N and Ctrl+N from direct chats with immediate composer focus", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });

    expect(screen.queryByRole("dialog", { name: "New 1:1 Chat" })).toBeNull();
    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(composer.disabled).toBe(false);
    expect(document.activeElement).toBe(composer);

    await waitFor(() => {
      const creates = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(1);
      expect(creates[0]).toMatchObject({
        command: "create_direct_chat",
        gateway_id: "atlas",
        profile: "default",
        model: "group/swift",
        reasoning_effort: "high",
      });
    });

    await bridge.dispatch({
      command: "open_conversation",
      conversation_id: "dm:boreal:sess-ops",
    });
    await screen.findByRole("heading", { name: "VPS Honcho Check" });

    fireEvent.keyDown(window, { key: "n", ctrlKey: true });

    expect(screen.queryByRole("dialog", { name: "New 1:1 Chat" })).toBeNull();
    expect(document.activeElement).toBe(screen.getByLabelText("Message composer"));

    await waitFor(() => {
      const creates = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(2);
      expect(creates[1]).toMatchObject({
        command: "create_direct_chat",
        gateway_id: "boreal",
        profile: "default",
        model: "claude-sonnet-4",
        reasoning_effort: "medium",
      });
    });
  });

  it("uses actual per-chat model over gateway default, strips non-applicable reasoning effort, and handles unavailable models", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    await bridge.dispatch({
      command: "set_session_config",
      conversation_id: "dm:atlas:sess-main",
      model: "claude-opus-4",
      provider: "anthropic",
      reasoning_effort: "low",
    });

    fireEvent.keyDown(window, { key: "n", metaKey: true });

    await waitFor(() => {
      const creates = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(1);
      expect(creates[0].model).toBe("claude-opus-4");
      expect(creates[0].reasoning_effort).toBe("low");
    });

    // Switch original chat to a fast non-reasoning model while stale effort remains on summary
    await bridge.dispatch({
      command: "open_conversation",
      conversation_id: "dm:atlas:sess-main",
    });
    await bridge.dispatch({
      command: "set_session_config",
      conversation_id: "dm:atlas:sess-main",
      model: "gemini-2.5-flash",
      provider: "google",
    });

    fireEvent.keyDown(window, { key: "n", ctrlKey: true });

    await waitFor(() => {
      const creates = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(2);
      expect(creates[1].model).toBe("gemini-2.5-flash");
      expect(creates[1].reasoning_effort).toBeUndefined();
    });

    // Unavailable model on research profile falls back to available profile model
    const unavailableBundle = createInitialMockData();
    const targetConv = unavailableBundle.snapshot.conversations.find(
      (c) => c.id === "dm:atlas:sess-main",
    )!;
    targetConv.profile = "research";
    targetConv.model = "retired-unavailable-model";
    targetConv.reasoning_effort = "high";
    unavailableBundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    cleanup();

    const bridge2 = new MockCoreBridge(unavailableBundle.snapshot);
    render(<App bridge={bridge2} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });

    await waitFor(() => {
      const creates = bridge2.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(1);
      expect(creates[0]).toMatchObject({
        gateway_id: "atlas",
        profile: "research",
        model: "gemini-2.5-pro",
        reasoning_effort: "high",
      });
    });
  });

  it("preserves old and new drafts through async creation and never sends into the old chat", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);
    const baseDispatch = bridge.dispatch.bind(bridge);
    const gate = createDeferred();

    bridge.dispatch = async (cmd: CoreCommand) => {
      if (cmd.command === "create_direct_chat") {
        await gate.promise;
      }
      return baseDispatch(cmd);
    };

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(composer, { target: { value: "keep in old chat" } });

    await waitFor(() => {
      expect(
        bridge.dispatchedCommands.some(
          (c) =>
            c.command === "set_conversation_draft" &&
            c.conversation_id === "dm:atlas:sess-main" &&
            c.text === "keep in old chat",
        ),
      ).toBe(true);
    });

    fireEvent.keyDown(window, { key: "n", metaKey: true });

    const activeComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(document.activeElement).toBe(activeComposer);
    expect(activeComposer.value).toBe("");

    fireEvent.change(activeComposer, { target: { value: "typed while creating" } });
    expect(activeComposer.value).toBe("typed while creating");

    gate.resolve();

    await waitFor(async () => {
      const snap = await bridge.getSnapshot();
      expect(snap.open_conversation_id).not.toBe("dm:atlas:sess-main");
    });

    const settledComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(settledComposer.value).toBe("typed while creating");
    expect(document.activeElement).toBe(settledComposer);

    fireEvent.keyDown(settledComposer, { key: "Enter" });

    await waitFor(() => {
      const sends = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "send_message" }> =>
          c.command === "send_message",
      );
      expect(sends).toHaveLength(1);
      expect(sends[0].conversation_id).not.toBe("dm:atlas:sess-main");
      expect(sends[0].text).toBe("typed while creating");
    });

    const finalSnap = await bridge.getSnapshot();
    const oldConv = finalSnap.conversations.find((c) => c.id === "dm:atlas:sess-main");
    expect(oldConv?.draft_text).toBe("keep in old chat");
  });

  it("prevents duplicate sessions on repeated keys, failed creation, and retry submit", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);
    const baseDispatch = bridge.dispatch.bind(bridge);
    const firstAttempt = createDeferred();
    let createCalls = 0;
    const seenIntents: Array<string | undefined> = [];

    bridge.dispatch = async (cmd: CoreCommand) => {
      if (cmd.command === "create_direct_chat") {
        createCalls += 1;
        seenIntents.push(cmd.intent_id);
        if (createCalls === 1) {
          await firstAttempt.promise;
        }
      }
      return baseDispatch(cmd);
    };

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    // Rapid repeated Cmd+N, Ctrl+N, and key-repeat while in flight
    fireEvent.keyDown(window, { key: "n", metaKey: true });
    fireEvent.keyDown(window, { key: "n", metaKey: true });
    fireEvent.keyDown(window, { key: "n", ctrlKey: true });
    fireEvent.keyDown(window, { key: "n", metaKey: true, repeat: true });

    await waitFor(() => expect(createCalls).toBe(1));

    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(composer, { target: { value: "survives transient failure" } });

    firstAttempt.reject(new Error("RPC session create failed"));

    await screen.findByText(/RPC session create failed/i);
    expect(composer.value).toBe("survives transient failure");

    // Submitting after failed creation retries with the same intent_id and sends into new chat
    fireEvent.keyDown(composer, { key: "Enter" });

    await waitFor(() => {
      const sends = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "send_message" }> =>
          c.command === "send_message",
      );
      expect(sends).toHaveLength(1);
      expect(sends[0].conversation_id).not.toBe("dm:atlas:sess-main");
      expect(sends[0].text).toBe("survives transient failure");
    });

    expect(createCalls).toBe(2);
    expect(seenIntents[0]).toBeTruthy();
    expect(seenIntents[1]).toBe(seenIntents[0]);

    const finalSnap = await bridge.getSnapshot();
    const createdConvs = finalSnap.conversations.filter(
      (c) =>
        c.kind === "direct" &&
        c.id !== "dm:atlas:sess-main" &&
        c.id !== "dm:boreal:sess-ops",
    );
    expect(createdConvs).toHaveLength(1);
  });

  it("handles group, empty, offline, and detached floating window cases gracefully", async () => {
    // 1. Group conversation open by default -> opens NewChatModal, Escape dismisses
    const groupBridge = new MockCoreBridge();
    render(<App bridge={groupBridge} />);
    await screen.findByRole("heading", { name: "Ops Council" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });
    expect(screen.getByRole("dialog", { name: "New 1:1 Chat" })).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "New 1:1 Chat" })).toBeNull();
    cleanup();

    // 2. Empty open_conversation_id -> opens NewChatModal gracefully
    const emptyBundle = createInitialMockData();
    emptyBundle.snapshot.open_conversation_id = null;
    const emptyBridge = new MockCoreBridge(emptyBundle.snapshot);
    render(<App bridge={emptyBridge} />);
    await screen.findByRole("heading", { name: "Homies Conduit Console" });

    fireEvent.keyDown(window, { key: "n", ctrlKey: true });
    expect(screen.getByRole("dialog", { name: "New 1:1 Chat" })).toBeInTheDocument();
    cleanup();

    // 3. Offline gateway on active direct chat -> does not create on offline gateway
    const offlineBundle = createInitialMockData();
    offlineBundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    offlineBundle.snapshot.gateways = offlineBundle.snapshot.gateways.map((gw) =>
      gw.gateway_id === "atlas" ? { ...gw, connected: false } : gw,
    );
    const offlineBridge = new MockCoreBridge(offlineBundle.snapshot);
    render(<App bridge={offlineBridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });
    expect(
      offlineBridge.dispatchedCommands.some((c) => c.command === "create_direct_chat"),
    ).toBe(false);
    expect(screen.getByRole("dialog", { name: "New 1:1 Chat" })).toBeInTheDocument();
    expect(screen.getByText(/atlas is offline/i)).toBeInTheDocument();
    cleanup();

    // 4. Detached floating chat window -> opens new composition in-place without snapping back
    const floatBridge = new MockCoreBridge();
    render(<App bridge={floatBridge} floatingConversationId="dm:atlas:sess-main" />);
    await screen.findByTestId("floating-chat-window");
    await screen.findByRole("heading", { name: "atlas Workspace" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });

    const floatComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(document.activeElement).toBe(floatComposer);

    await waitFor(async () => {
      const snap = await floatBridge.getSnapshot();
      expect(snap.open_conversation_id).toMatch(/^dm:atlas:sess-\d+$/);
      expect(snap.open_conversation_id).not.toBe("dm:atlas:sess-main");
    });

    fireEvent.change(floatComposer, { target: { value: "hello from detached window" } });
    fireEvent.keyDown(floatComposer, { key: "Enter" });

    await waitFor(() => {
      const sends = floatBridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "send_message" }> =>
          c.command === "send_message",
      );
      expect(sends).toHaveLength(1);
      expect(sends[0].conversation_id).not.toBe("dm:atlas:sess-main");
      expect(sends[0].text).toBe("hello from detached window");
    });
  });
});
