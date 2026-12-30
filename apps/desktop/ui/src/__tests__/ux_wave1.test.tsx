import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { MockCoreBridge } from "../ipc/mockBridge";
import { createInitialMockData } from "../ipc/mockData";
import { commandsOf, renderApp } from "../test/renderApp";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

describe("Homies UX Wave 1", () => {
  it("renders reasoning, tool events, and final text as separate surfaces and preserves reasoning state", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));

    const timeline = screen.getByRole("region", { name: "Chat Timeline" });
    const reasoningSurface = within(timeline).getByLabelText("Reasoning");
    const toolSurface = within(timeline).getByLabelText("Tool shell_exec");
    const msgBubble = within(timeline).getByLabelText("Message from Default");

    expect(reasoningSurface.getAttribute("data-surface")).toBe("reasoning");
    expect(toolSurface.getAttribute("data-surface")).toBe("tool");
    expect(msgBubble.getAttribute("data-surface")).toBe("message");

    // Final message bubble must never embed reasoning or tool cards inside itself.
    expect(within(msgBubble).queryByText(/Inspecting workspace crates/)).toBeNull();
    expect(within(msgBubble).queryByText("shell_exec")).toBeNull();

    // Historical reasoning starts collapsed, expands on click, and persists across conversation switches.
    const reasoningToggle = within(reasoningSurface).getByRole("button");
    expect(reasoningToggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(reasoningToggle);
    expect(reasoningToggle).toHaveAttribute("aria-expanded", "true");
    expect(within(reasoningSurface).getByText("Inspecting workspace crates and Tauri IPC commands.")).toBeInTheDocument();

    // Tool card expands to show arguments and output.
    const toolToggle = within(toolSurface).getByRole("button");
    expect(toolToggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toolToggle);
    expect(toolToggle).toHaveAttribute("aria-expanded", "true");
    expect(within(toolSurface).getByText("Output")).toBeInTheDocument();

    // Switch away and back -> reasoning remains expanded.
    fireEvent.click(within(sidebar).getByText("Ops Council"));
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));
    const persistedToggle = within(within(timeline).getByLabelText("Reasoning")).getByRole("button");
    expect(persistedToggle).toHaveAttribute("aria-expanded", "true");

    // Streaming split + soap bubbles outside message bubbles.
    const snap = await bridge.getSnapshot();
    snap.conversations = snap.conversations.map((c) =>
      c.id === "dm:atlas:sess-main" ? { ...c, working: true } : c,
    );
    snap.open_streaming_thinking = "Planning incremental patch";
    snap.open_streaming_text = "Streaming final summary";
    snap.open_tool_events = [
      {
        call_id: "stream-tc-1",
        name: "read_file",
        arguments: { path: "src/App.tsx" },
        is_error: false,
        completed: false,
      },
    ];
    snap.open_messages = [
      ...snap.open_messages,
      {
        id: "ev-sys",
        conversation_id: "dm:atlas:sess-main",
        seq: 10,
        role: "system",
        sender_name: "System",
        is_outgoing: false,
        text: "Session reconnected",
        tool_events: [],
        timestamp: 1765330010,
        event_kind: "system.notice",
      },
      {
        id: "ev-inter",
        conversation_id: "dm:atlas:sess-main",
        seq: 11,
        role: "assistant",
        sender_name: "Default",
        is_outgoing: false,
        text: "Intermediate checkpoint reached",
        tool_events: [],
        timestamp: 1765330020,
        event_kind: "message.intermediate",
      },
    ];
    await act(async () => {
      await bridge.dispatch({ command: "open_conversation", conversation_id: "dm:atlas:sess-main" });
    });
    // Emit updated snapshot directly via state update path using a fresh bridge subscriber trigger:
    const customBridge = new MockCoreBridge(snap);
    cleanup();
    const { container: streamContainer } = await renderApp(customBridge);

    const streamReasoning = screen.getByLabelText("Streaming reasoning");
    const streamText = screen.getByLabelText("Streaming response");
    const soapDock = screen.getByTestId("thinking-bubbles");
    expect(streamReasoning.contains(streamText)).toBe(false);
    expect(streamText.contains(streamReasoning)).toBe(false);
    expect(soapDock.closest(".msg-bubble")).toBeNull();
    expect(streamContainer.querySelector('[data-surface="service"]')).toHaveTextContent("Session reconnected");
    expect(streamContainer.querySelector('[data-surface="intermediate"]')).toHaveTextContent("Intermediate checkpoint reached");
  });

  it("uses group identity in group header with per-message sender avatars, and agent avatar in 1:1 header", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    const header = screen.getByTestId("timeline-header");
    expect(within(header).getByLabelText("Ops Council group avatar")).toBeInTheDocument();
    expect(within(header).getByText("Ops Council")).toBeInTheDocument();
    expect(within(header).getByText("2 members across atlas + maple")).toBeInTheDocument();
    expect(within(header).queryByText("ATLAS Core")).toBeNull();
    expect(within(header).queryByText("Maple Win")).toBeNull();

    // Every incoming group message row has sender avatar + name.
    const row2 = screen.getByTestId("msg-row-rm-2");
    expect(within(row2).getByAltText("ATLAS Core avatar")).toBeInTheDocument();
    expect(within(row2).getByText(/ATLAS Core/)).toBeInTheDocument();

    const row3 = screen.getByTestId("msg-row-rm-3");
    expect(within(row3).getByAltText("Maple Win avatar")).toBeInTheDocument();
    expect(within(row3).getByText(/Maple Win/)).toBeInTheDocument();

    // Switch to 1:1 chat -> header shows agent avatar image; message row omits repeated avatar.
    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));
    expect(within(header).getByAltText("atlas Workspace avatar")).toBeInTheDocument();
    expect(screen.queryByTestId("msg-row-dm-2")).toBeNull();
  });

  it("replaces sidebar message preview with working indicator while working and preserves drafts", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.conversations = bundle.snapshot.conversations.map((c) => {
      if (c.id === "dm:boreal:sess-ops") {
        return { ...c, working: true, live_status_label: "Scanning journalctl…" };
      }
      if (c.id === "dm:atlas:sess-main") {
        return { ...c, working: true, draft_text: "Hold deployment" };
      }
      return c;
    });
    const bridge = new MockCoreBridge(bundle.snapshot);
    await renderApp(bridge);

    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    const vpsRow = within(sidebar).getByText("VPS Honcho Check").closest("button")!;
    expect(within(vpsRow).getByTestId("typing-indicator")).toHaveTextContent("Scanning journalctl…");
    expect(within(vpsRow).queryByText("Check Honcho service memory usage on VPS.")).toBeNull();

    const m1Row = within(sidebar).getByText("atlas Workspace").closest("button")!;
    expect(within(m1Row).getByText("Hold deployment")).toBeInTheDocument();
  });

  it("automatically loads earlier history when scrolling near top with open_has_more", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_has_more = true;
    const bridge = new MockCoreBridge(bundle.snapshot);
    const { container } = await renderApp(bridge);

    const scroller = container.querySelector(".timeline-messages") as HTMLDivElement;
    expect(scroller).not.toBeNull();

    Object.defineProperty(scroller, "scrollHeight", { value: 1200, configurable: true });
    Object.defineProperty(scroller, "clientHeight", { value: 500, configurable: true });
    Object.defineProperty(scroller, "scrollTop", { value: 16, writable: true, configurable: true });

    fireEvent.scroll(scroller);

    await waitFor(() => {
      expect(commandsOf(bridge, "load_more_messages")).toHaveLength(1);
    });
    expect(await screen.findByText("Earlier transcript history loaded cleanly.")).toBeInTheDocument();
  });

  it("supports subagent steering and interruption in ActivityPanel", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    fireEvent.click(screen.getByLabelText("Open activity"));
    const panel = await screen.findByTestId("activity-panel");
    expect(within(panel).getByText("Protocol Reviewer")).toBeInTheDocument();
    expect(within(panel).getByText(/sess-sub-1/)).toBeInTheDocument();

    fireEvent.click(within(panel).getByRole("button", { name: "Steer" }));
    const steerInput = within(panel).getByLabelText("Steer Protocol Reviewer");
    fireEvent.change(steerInput, { target: { value: "Verify WS ticket expiry" } });
    fireEvent.click(within(panel).getByRole("button", { name: "Send" }));

    await waitFor(() => {
      expect(commandsOf(bridge, "steer_subagent")).toHaveLength(1);
    });
    expect(commandsOf(bridge, "steer_subagent")[0]?.message).toBe("Verify WS ticket expiry");

    fireEvent.click(within(panel).getByRole("button", { name: "Stop" }));
    await waitFor(() => {
      expect(commandsOf(bridge, "interrupt_subagent")).toHaveLength(1);
    });
    expect(within(panel).getByText("INTERRUPTED")).toBeInTheDocument();
  });

  it("handles Conduit incoming CallSheet, Accept -> CallHud, End, and outgoing calls", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    act(() => {
      bridge.simulateIncomingCall({
        call_id: "ring-wave1-1",
        gateway_id: "atlas",
        profile: "default",
        title: "atlas Workspace",
        conversation_id: "dm:atlas:sess-main",
        session_ids: ["sess-main"],
        reason: "Needs quick sign-off",
      });
    });

    const sheet = await screen.findByTestId("call-sheet");
    expect(within(sheet).getByText("atlas Workspace")).toBeInTheDocument();
    expect(within(sheet).getByText("Needs quick sign-off")).toBeInTheDocument();

    fireEvent.click(within(sheet).getByLabelText("Accept call"));
    await waitFor(() => {
      expect(commandsOf(bridge, "answer_conduit_call")).toHaveLength(1);
      expect(screen.queryByTestId("call-sheet")).toBeNull();
    });
    expect(commandsOf(bridge, "answer_conduit_call")[0]?.hold_s).toBe(300);

    const hud = await screen.findByTestId("call-hud");
    expect(within(hud).getByText("atlas Workspace")).toBeInTheDocument();

    fireEvent.click(within(hud).getByLabelText("End call"));
    await waitFor(() => {
      expect(commandsOf(bridge, "answer_conduit_call")).toHaveLength(2);
      expect(screen.queryByTestId("call-hud")).toBeNull();
    });
    expect(commandsOf(bridge, "answer_conduit_call")[1]?.hold_s).toBe(0);

    // Outgoing call from header button.
    fireEvent.click(screen.getByLabelText("Start call"));
    const outgoingHud = await screen.findByTestId("call-hud-outgoing");
    expect(within(outgoingHud).getByText(/Calling Ops Council/)).toBeInTheDocument();
    expect(commandsOf(bridge, "request_conduit_call")).toHaveLength(1);
  });

  it("edits profile persona and avatar via PersonaEditorModal", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));

    fireEvent.click(await screen.findByRole("button", { name: /Edit Persona/i }));
    const dialog = await screen.findByRole("dialog", { name: "Edit Agent Persona" });

    fireEvent.change(within(dialog).getByLabelText("Display Name"), {
      target: { value: "ATLAS Architect" },
    });
    fireEvent.change(within(dialog).getByLabelText("Description"), {
      target: { value: "Systems lead on macOS node" },
    });
    fireEvent.change(within(dialog).getByLabelText("SOUL and Persona instructions"), {
      target: { value: "Verify every invariant before shipping." },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Save Persona" }));

    await waitFor(() => {
      expect(commandsOf(bridge, "update_profile_persona")).toHaveLength(1);
    });
    const cmd = commandsOf(bridge, "update_profile_persona")[0];
    expect(cmd?.display_name).toBe("ATLAS Architect");
    expect(cmd?.soul).toBe("Verify every invariant before shipping.");
    expect(await screen.findByText("ATLAS Architect")).toBeInTheDocument();
  });
});
