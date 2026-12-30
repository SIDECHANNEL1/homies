import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { MockCoreBridge } from "../ipc/mockBridge";
import { createInitialMockData } from "../ipc/mockData";
import type { AppStateSnapshot, CoreCommand, CoreEvent } from "../types/core";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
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

function attachExternalStateInjector(bridge: MockCoreBridge) {
  const listeners = new Set<(ev: CoreEvent) => void>();
  const baseSubscribe = bridge.subscribe.bind(bridge);
  bridge.subscribe = (fn: (ev: CoreEvent) => void) => {
    listeners.add(fn);
    const unsub = baseSubscribe(fn);
    return () => {
      listeners.delete(fn);
      unsub();
    };
  };
  return {
    emitSnapshot(snap: AppStateSnapshot) {
      for (const fn of listeners) {
        fn({ event: "state_updated", snapshot: structuredClone(snap) });
      }
    },
  };
}

function injectConcurrentNoise(snap: AppStateSnapshot) {
  snap.conversations.unshift(
    {
      id: "dm:atlas:intruder-same-gw",
      kind: "direct",
      title: "Intruder Same Gateway",
      gateway_id: "atlas",
      gateway_labels: ["atlas"],
      participating_gateway_ids: ["atlas"],
      profile: "default",
      model: "group/swift",
      provider: "cedar",
      session_id: "intruder-same-gw",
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
    },
    {
      id: "room:conduit-intruder-group",
      kind: "group",
      title: "Intruder Group",
      gateway_id: "atlas",
      gateway_labels: ["atlas"],
      participating_gateway_ids: ["atlas"],
      room_id: "conduit-intruder-group",
      transport: "host_rpc",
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
    },
  );
  snap.open_conversation_id = "dm:atlas:intruder-same-gw";
}

describe("Exact SessionCreate intent confirmation without ID guessing", () => {
  it("resolves exact SessionCreate intent across shortcut, contacts, manual, and detached paths despite concurrent chats, groups, selection drift, and repeated callbacks", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);
    const injector = attachExternalStateInjector(bridge);
    const baseDispatch = bridge.dispatch.bind(bridge);
    const gate = createDeferred();
    let activeCreateIntent: string | undefined;

    bridge.dispatch = async (cmd: CoreCommand) => {
      if (cmd.command === "create_direct_chat") {
        activeCreateIntent = cmd.intent_id;
        await baseDispatch({
          command: "create_group",
          name: "Concurrent Group",
          host_gateway_id: "atlas",
          members: [
            {
              gateway_id: "atlas",
              profile: "default",
              handle: "atlas",
              display_name: "atlas Main",
            },
          ],
        });
        await gate.promise;
        await baseDispatch(cmd);
        // Emit repeated snapshots with a newer same-gateway chat + group and hijacked selection
        const snap = await bridge.getSnapshot();
        injectConcurrentNoise(snap);
        injector.emitSnapshot(snap);
        injector.emitSnapshot(snap);
        return;
      }
      return baseDispatch(cmd);
    };

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    // 1. Shortcut create + config override + draft + first send under concurrent noise
    fireEvent.keyDown(window, { key: "n", metaKey: true });
    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(composer, { target: { value: "exact shortcut message" } });

    fireEvent.click(screen.getByRole("button", { name: "Model and reasoning settings" }));
    fireEvent.click(screen.getByRole("option", { name: /claude-opus-4/i }));

    fireEvent.keyDown(composer, { key: "Enter" });
    gate.resolve();

    const confirmedShortcutId = await waitFor(async () => {
      expect(activeCreateIntent).toBeTruthy();
      const id = await bridge.resolveSessionCreate(activeCreateIntent!);
      expect(id).toBeTruthy();
      return id!;
    });
    expect(confirmedShortcutId).not.toBe("dm:atlas:intruder-same-gw");

    await waitFor(() => {
      const sends = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "send_message" }> =>
          c.command === "send_message",
      );
      expect(sends).toHaveLength(1);
      expect(sends[0].conversation_id).toBe(confirmedShortcutId);
      expect(sends[0].text).toBe("exact shortcut message");
    });

    const configs = bridge.dispatchedCommands.filter(
      (c): c is Extract<CoreCommand, { command: "set_session_config" }> =>
        c.command === "set_session_config",
    );
    expect(configs).toHaveLength(1);
    expect(configs[0].conversation_id).toBe(confirmedShortcutId);
    expect(configs[0].model).toBe("claude-opus-4");
    expect((await bridge.getSnapshot()).open_conversation_id).toBe(confirmedShortcutId);
    cleanup();

    // 2. Contacts route + Manual NewChatModal + Detached window confirmation
    const contactBridge = new MockCoreBridge();
    render(<App bridge={contactBridge} />);
    await screen.findByRole("heading", { name: "Ops Council" });

    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByRole("tab", { name: "Homies" }));
    const researchBtn = within(sidebar).getByRole("button", { name: "Research" });
    fireEvent.click(researchBtn);
    fireEvent.click(researchBtn); // repeated callback is deduplicated

    const contactComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(document.activeElement).toBe(contactComposer);

    const contactCreateId = await waitFor(async () => {
      const creates = contactBridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(1);
      expect(creates[0].profile).toBe("research");
      const id = await contactBridge.resolveSessionCreate(creates[0].intent_id!);
      expect(id).toBeTruthy();
      return id!;
    });

    fireEvent.change(contactComposer, { target: { value: "hello research" } });
    fireEvent.keyDown(contactComposer, { key: "Enter" });
    await waitFor(() => {
      const sends = contactBridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "send_message" }> =>
          c.command === "send_message",
      );
      expect(sends).toHaveLength(1);
      expect(sends[0].conversation_id).toBe(contactCreateId);
    });

    // Manual NewChatModal
    fireEvent.click(screen.getByRole("button", { name: "New 1:1 Chat" }));
    const modal = await screen.findByRole("dialog", { name: "New 1:1 Chat" });
    fireEvent.change(within(modal).getByLabelText("Chat title"), {
      target: { value: "Manual Confirmed" },
    });
    fireEvent.click(within(modal).getByRole("button", { name: "Start chat" }));
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "New 1:1 Chat" })).toBeNull();
    });
    await screen.findByRole("heading", { name: "Manual Confirmed" });
    expect(document.activeElement).toBe(screen.getByLabelText("Message composer"));
    cleanup();

    // Detached floating window under concurrent noise
    const floatBridge = new MockCoreBridge();
    const floatBaseDispatch = floatBridge.dispatch.bind(floatBridge);
    floatBridge.dispatch = async (cmd: CoreCommand) => {
      await floatBaseDispatch(cmd);
      if (cmd.command === "create_direct_chat") {
        // Simulate another chat stealing global open_conversation_id
        await floatBaseDispatch({
          command: "open_conversation",
          conversation_id: "dm:boreal:sess-ops",
        });
      }
    };
    render(<App bridge={floatBridge} floatingConversationId="dm:atlas:sess-main" />);
    await screen.findByTestId("floating-chat-window");
    await screen.findByRole("heading", { name: "atlas Workspace" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });
    const floatCreates = await waitFor(() => {
      const list = floatBridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(list).toHaveLength(1);
      return list;
    });
    const exactDetachedId = await floatBridge.resolveSessionCreate(floatCreates[0].intent_id!);
    expect(exactDetachedId).toBeTruthy();

    const floatInput = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(floatInput, { target: { value: "detached send" } });
    fireEvent.keyDown(floatInput, { key: "Enter" });

    await waitFor(() => {
      const sends = floatBridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "send_message" }> =>
          c.command === "send_message",
      );
      expect(sends).toHaveLength(1);
      expect(sends[0].conversation_id).toBe(exactDetachedId);
    });
  });

  it("stays unsent, preserves draft and attachments, and never guesses or replays on missing or wrong confirmation", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);

    // Force missing confirmation even though MockCoreBridge created a conversation in snapshot
    let confirmationResponse: string | null = null;
    bridge.resolveSessionCreate = vi.fn(async () => confirmationResponse);

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });

    await screen.findByText(/not confirmed/i);
    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    const fileInput = screen.getByLabelText("Attach files") as HTMLInputElement;
    const file = new File(["payload"], "evidence.txt", { type: "text/plain" });
    fireEvent.change(fileInput, { target: { files: [file] } });
    await waitFor(() => expect(screen.getByText("evidence.txt")).toBeInTheDocument());

    fireEvent.change(composer, { target: { value: "must stay unsent" } });

    // Wrong confirmation 1: group room ID
    confirmationResponse = "room:conduit-ops-council";
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(screen.getAllByRole("alert").some((el) => /not confirmed/i.test(el.textContent ?? ""))).toBe(
        true,
      ),
    );
    expect(composer.value).toBe("must stay unsent");
    expect(screen.getByText("evidence.txt")).toBeInTheDocument();

    // Wrong confirmation 2: direct conversation on a different gateway
    confirmationResponse = "dm:boreal:sess-ops";
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(
        screen.getAllByRole("alert").some((el) => /unexpected gateway/i.test(el.textContent ?? "")),
      ).toBe(true),
    );
    expect(composer.value).toBe("must stay unsent");
    expect(screen.getByText("evidence.txt")).toBeInTheDocument();

    // Zero send_message calls and underlying selection was not stolen
    expect(bridge.dispatchedCommands.some((c) => c.command === "send_message")).toBe(false);
    const snap = await bridge.getSnapshot();
    expect(snap.open_conversation_id).toBe("dm:atlas:sess-main");

    // Manual NewChatModal also rejects missing confirmation without closing or stealing selection
    confirmationResponse = null;
    fireEvent.click(screen.getByRole("button", { name: "New 1:1 Chat" }));
    const modal = await screen.findByRole("dialog", { name: "New 1:1 Chat" });
    fireEvent.click(within(modal).getByRole("button", { name: "Start chat" }));
    await within(modal).findByText(/not confirmed/i);
    expect(screen.getByRole("dialog", { name: "New 1:1 Chat" })).toBeInTheDocument();
    expect((await bridge.getSnapshot()).open_conversation_id).toBe("dm:atlas:sess-main");
  });

  it("keeps the first draft until the inherited provider is applied to the exact session", async () => {
    const { snapshot } = createInitialMockData();
    const source = snapshot.conversations.find((c) => c.id === "dm:atlas:sess-main")!;
    snapshot.open_conversation_id = source.id;
    snapshot.gateways.find((g) => g.gateway_id === source.gateway_id)!.model_providers = [];
    source.model = "custom-model";
    source.provider = "custom-provider";
    const bridge = new MockCoreBridge(snapshot);
    const dispatch = bridge.dispatch.bind(bridge);
    const gate = createDeferred();
    const configs: Extract<CoreCommand, { command: "set_session_config" }>[] = [];
    bridge.dispatch = async (cmd) => {
      if (cmd.command === "set_session_config") {
        configs.push(cmd);
        if (configs.length === 1) {
          await gate.promise;
          throw new Error("Provider unavailable");
        }
      }
      return dispatch(cmd);
    };
    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: source.title });
    fireEvent.keyDown(window, { key: "n", metaKey: true });
    await waitFor(() => expect(configs).toHaveLength(1));
    const create = bridge.dispatchedCommands.find((c) => c.command === "create_direct_chat")!;
    const id = await bridge.resolveSessionCreate(create.intent_id!);
    expect(id).toBeTruthy();
    expect(configs[0]).toMatchObject({ conversation_id: id, model: source.model, provider: source.provider });
    const composer = screen.getByLabelText("Message composer");
    fireEvent.change(composer, { target: { value: "keep this draft" } });
    fireEvent.keyDown(composer, { key: "Enter" });
    gate.resolve();
    await screen.findByText(/Provider unavailable/i);
    expect(composer).toHaveValue("keep this draft");
    const sends = () => bridge.dispatchedCommands.filter((c) => c.command === "send_message");
    expect(sends()).toHaveLength(0);
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() => expect(sends()).toHaveLength(1));
    expect(configs).toEqual([configs[0], configs[0]]);
    expect(sends()[0]).toMatchObject({ conversation_id: id, text: "keep this draft" });
    expect((await bridge.getSnapshot()).conversations.filter((c) => c.id === id)).toHaveLength(1);
  });

  it("enforces locked state, kind validation, and parameter binding on MockCoreBridge.resolveSessionCreate", async () => {
    const bridge = new MockCoreBridge();
    await bridge.dispatch({
      command: "create_direct_chat",
      gateway_id: "atlas",
      profile: "default",
      model: "group/swift",
      intent_id: "intent-create-1",
    });
    const createdId = await bridge.resolveSessionCreate("intent-create-1");
    expect(createdId).toMatch(/^dm:atlas:sess-\d+$/);

    // Mismatched parameters on same intent_id must reject
    await expect(
      bridge.dispatch({
        command: "create_direct_chat",
        gateway_id: "boreal",
        profile: "default",
        intent_id: "intent-create-1",
      }),
    ).rejects.toThrow(/already bound/i);

    // DirectSend intent must never resolve via resolveSessionCreate
    await bridge.dispatch({
      command: "send_message",
      conversation_id: createdId!,
      text: "hello",
      intent_id: "intent-send-1",
    });
    expect(await bridge.resolveSessionCreate("intent-send-1")).toBeNull();
    expect(await bridge.resolveSessionCreate("unknown")).toBeNull();

    // Locked bridge must reject lookup
    await bridge.dispatch({ command: "lock_app" });
    await expect(bridge.resolveSessionCreate("intent-create-1")).rejects.toThrow(/locked/i);
  });
});
