import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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

describe("Direct composition abandonment, replacement, token stability, focus, and attachments", () => {
  it("never sends stale draft, config, or queued first send and never steals selection when abandoned", async () => {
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

    // Start pending creation A, change model config, type draft, and trigger send while in flight
    fireEvent.keyDown(window, { key: "n", metaKey: true });
    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(composer, { target: { value: "stale abandoned prompt" } });

    fireEvent.click(screen.getByRole("button", { name: "Model and reasoning settings" }));
    fireEvent.click(screen.getByRole("option", { name: /claude-opus-4/i }));
    fireEvent.keyDown(composer, { key: "Enter" });

    // User abandons pending creation A by opening another existing chat
    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByText("VPS Honcho Check"));
    await screen.findByRole("heading", { name: "VPS Honcho Check" });

    // Composer on VPS Honcho Check is immediately unlocked and clean
    const vpsComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(vpsComposer.value).toBe("");

    // Late completion of abandoned create_direct_chat must NOT send message, config, or draft, nor steal selection
    gate.resolve();
    await new Promise((r) => setTimeout(r, 30));

    expect(bridge.dispatchedCommands.some((c) => c.command === "send_message")).toBe(false);
    expect(bridge.dispatchedCommands.some((c) => c.command === "set_session_config")).toBe(false);
    expect(
      bridge.dispatchedCommands.some(
        (c) => c.command === "set_conversation_draft" && c.text === "stale abandoned prompt",
      ),
    ).toBe(false);

    await waitFor(async () => {
      expect((await bridge.getSnapshot()).open_conversation_id).toBe("dm:boreal:sess-ops");
    });
    expect(screen.getByRole("heading", { name: "VPS Honcho Check" })).toBeInTheDocument();
  });

  it("isolates replaced pending creations across contacts and manual create so old intents cannot steal selection or send", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);
    const baseDispatch = bridge.dispatch.bind(bridge);
    const firstCreateGate = createDeferred();
    const secondCreateGate = createDeferred();
    const creates: Extract<CoreCommand, { command: "create_direct_chat" }>[] = [];

    bridge.dispatch = async (cmd: CoreCommand) => {
      if (cmd.command === "create_direct_chat") {
        creates.push(cmd);
        if (creates.length === 1) await firstCreateGate.promise;
        else if (creates.length === 2) await secondCreateGate.promise;
      }
      return baseDispatch(cmd);
    };

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    // 1. Start pending A on atlas and queue a draft + send
    fireEvent.keyDown(window, { key: "n", metaKey: true });
    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(composer, { target: { value: "stale atlas send" } });
    fireEvent.keyDown(composer, { key: "Enter" });

    // 2. Replace pending A by clicking VPS Core contact in Homies tab
    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByRole("tab", { name: "Homies" }));
    fireEvent.click(within(sidebar).getByRole("button", { name: "VPS Core" }));

    const replacedComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(replacedComposer.value).toBe("");
    fireEvent.change(replacedComposer, { target: { value: "fresh vps prompt" } });

    // Resolve replacement B first, then resolve abandoned A late
    await waitFor(() => expect(creates).toHaveLength(2));
    secondCreateGate.resolve();
    expect(creates[0].intent_id).not.toBe(creates[1].intent_id);

    const vpsConvId = await waitFor(async () => {
      const id = await bridge.resolveSessionCreate(creates[1].intent_id!);
      expect(id).toBeTruthy();
      return id!;
    });

    firstCreateGate.resolve();
    await waitFor(async () => {
      expect(await bridge.resolveSessionCreate(creates[0].intent_id!)).toBeTruthy();
    });

    // Abandoned A never sent its message and did not steal selection from B
    expect(bridge.dispatchedCommands.some((c) => c.command === "send_message")).toBe(false);
    await waitFor(async () => {
      expect((await bridge.getSnapshot()).open_conversation_id).toBe(vpsConvId);
    });

    // Sending on B uses B's confirmed conversation and a fresh send intent (not A's create or send intent)
    const liveComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(liveComposer.value).toBe("fresh vps prompt");
    fireEvent.keyDown(liveComposer, { key: "Enter" });

    await waitFor(() => {
      const sends = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "send_message" }> =>
          c.command === "send_message",
      );
      expect(sends).toHaveLength(1);
      expect(sends[0].conversation_id).toBe(vpsConvId);
      expect(sends[0].text).toBe("fresh vps prompt");
      expect(sends[0].intent_id).not.toBe(creates[0].intent_id);
      expect(sends[0].intent_id).not.toBe(creates[1].intent_id);
    });
  });

  it("keeps stable create and send tokens across identical retries while preserving keyboard focus and attachments", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:atlas:sess-main";
    const bridge = new MockCoreBridge(bundle.snapshot);
    const baseDispatch = bridge.dispatch.bind(bridge);
    const initialGate = createDeferred();

    let createAttempts = 0;
    let sendAttempts = 0;
    const createIntentIds: Array<string | undefined> = [];
    const sendIntentIds: Array<string | undefined> = [];

    bridge.dispatch = async (cmd: CoreCommand) => {
      if (cmd.command === "create_direct_chat") {
        createAttempts += 1;
        createIntentIds.push(cmd.intent_id);
        if (createAttempts === 1) {
          await initialGate.promise;
          throw new Error("Transient create failure");
        }
      }
      if (cmd.command === "send_message") {
        sendAttempts += 1;
        sendIntentIds.push(cmd.intent_id);
        if (sendAttempts === 1) {
          throw new Error("Transient first send failure");
        }
      }
      return baseDispatch(cmd);
    };

    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "atlas Workspace" });

    fireEvent.keyDown(window, { key: "n", metaKey: true });
    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(document.activeElement).toBe(composer);

    // Attach file and type text while creation is pending
    const fileInput = screen.getByLabelText("Attach files") as HTMLInputElement;
    const file = new File(["report"], "report.txt", { type: "text/plain" });
    fireEvent.change(fileInput, { target: { files: [file] } });
    await waitFor(() => expect(screen.getByText("report.txt")).toBeInTheDocument());

    fireEvent.change(composer, { target: { value: "analyze attached report" } });

    // Trigger first send while create #1 is in flight -> create #1 fails
    fireEvent.keyDown(composer, { key: "Enter" });
    initialGate.resolve();

    await waitFor(() =>
      expect(
        screen.getAllByRole("alert").some((el) => /Transient create failure/i.test(el.textContent ?? "")),
      ).toBe(true),
    );
    expect(createAttempts).toBe(1);
    expect(sendAttempts).toBe(0);
    expect(composer.value).toBe("analyze attached report");
    expect(screen.getByText("report.txt")).toBeInTheDocument();
    expect(document.activeElement).toBe(composer);

    // Retry #1 (identical): create #2 succeeds with SAME create token, then send #1 fails!
    fireEvent.keyDown(composer, { key: "Enter" });
    await waitFor(() =>
      expect(
        screen.getAllByRole("alert").some((el) => /Transient first send failure/i.test(el.textContent ?? "")),
      ).toBe(true),
    );
    expect(createAttempts).toBe(2);
    expect(createIntentIds[0]).toBeTruthy();
    expect(createIntentIds[1]).toBe(createIntentIds[0]);
    expect(sendAttempts).toBe(1);

    // Attachment, draft text, and keyboard focus survive pending -> confirmed transition and failed send!
    const settledComposer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(settledComposer.value).toBe("analyze attached report");
    expect(screen.getByText("report.txt")).toBeInTheDocument();
    expect(document.activeElement).toBe(settledComposer);

    // Retry #2 (identical): does NOT re-run create_direct_chat, reuses EXACT same send token, and succeeds!
    fireEvent.keyDown(settledComposer, { key: "Enter" });
    await waitFor(() => expect(settledComposer.value).toBe(""));

    expect(createAttempts).toBe(2);
    expect(sendAttempts).toBe(2);
    expect(sendIntentIds[0]).toBeTruthy();
    expect(sendIntentIds[1]).toBe(sendIntentIds[0]);
    expect(sendIntentIds[0]).not.toBe(createIntentIds[0]);

    const confirmedId = await bridge.resolveSessionCreate(createIntentIds[0]!);
    const finalSend = bridge.dispatchedCommands.find(
      (c): c is Extract<CoreCommand, { command: "send_message" }> =>
        c.command === "send_message",
    );
    expect(finalSend?.conversation_id).toBe(confirmedId);
    expect(finalSend?.attachments).toHaveLength(1);
    expect(finalSend?.attachments?.[0]?.name).toBe("report.txt");
  });
});
