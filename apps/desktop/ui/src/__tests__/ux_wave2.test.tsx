import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { MockCoreBridge } from "../ipc/mockBridge";
import { createInitialMockData } from "../ipc/mockData";
import { commandsOf, renderApp } from "../test/renderApp";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  window.localStorage.clear();
});

describe("Homies UX Wave 2 Wiring", () => {
  it("resolves profile_avatars across 1:1 header, composer, inspector, and composite group identity", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    // Group header renders composite group avatar (never single sender) while rows show individual avatars.
    const header = screen.getByTestId("timeline-header");
    const groupAvatar = within(header).getByLabelText("Ops Council group avatar");
    expect(groupAvatar.querySelector(".avatar-composite-grid")).not.toBeNull();
    expect(within(header).queryByText("ATLAS Core")).toBeNull();

    const row2 = screen.getByTestId("msg-row-rm-2");
    expect(within(row2).getByAltText("ATLAS Core avatar")).toHaveAttribute(
      "src",
      expect.stringContaining("data:image/svg+xml"),
    );

    // Switch to 1:1 chat -> header & composer & inspector resolve gateway.profile_avatars.
    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));
    expect(within(header).getByAltText("atlas Workspace avatar")).toHaveAttribute(
      "src",
      expect.stringContaining("data:image/svg+xml"),
    );
    const trigger = await screen.findByLabelText("Model and reasoning settings");
    expect(trigger.querySelector("img.chat-avatar-img")).toBeNull();
    expect(trigger.querySelector(".composer-trigger-model")).not.toBeNull();
  });

  it("validates persona uploads, dispatches only changed persona sections, and clears avatar", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));

    fireEvent.click(await screen.findByRole("button", { name: /Edit Persona/i }));
    const dialog = await screen.findByRole("dialog", { name: "Edit Agent Persona" });

    // Reject unsupported file MIME type.
    const fileInput = within(dialog).getByLabelText("Upload avatar image") as HTMLInputElement;
    const badMime = new File(["hello"], "avatar.gif", { type: "image/gif" });
    fireEvent.change(fileInput, { target: { files: [badMime] } });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "Avatar must be a PNG, JPEG, or WebP image.",
    );

    // Reject oversized (>2MB) PNG file.
    const bigBytes = new Uint8Array(2 * 1024 * 1024 + 16);
    const bigFile = new File([bigBytes], "huge.png", { type: "image/png" });
    fireEvent.change(fileInput, { target: { files: [bigFile] } });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "Avatar image must be 2 MB or smaller.",
    );

    // Change only Bot Title + Clear Avatar -> payload omits unchanged display_name / description / soul.
    fireEvent.change(within(dialog).getByLabelText("Bot Title"), {
      target: { value: "Glass Architect" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Clear Avatar" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Save Persona" }));

    await waitFor(() => {
      expect(commandsOf(bridge, "update_profile_persona")).toHaveLength(1);
    });
    const cmd = commandsOf(bridge, "update_profile_persona")[0];
    expect(cmd?.bot_title).toBe("Glass Architect");
    expect(cmd?.clear_avatar).toBe(true);
    expect(cmd?.avatar_data_url).toBeNull();
    expect(cmd?.display_name).toBeUndefined();
    expect(cmd?.description).toBeUndefined();
    expect(cmd?.soul).toBeUndefined();

    // Updated title and cleared avatar reflect in inspector.
    expect(await screen.findByText(/Glass Architect/)).toBeInTheDocument();
  });

  it("refreshes subagent list after steer_subagent and interrupt_subagent in ActivityPanel", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    fireEvent.click(screen.getByLabelText("Open activity"));
    const panel = await screen.findByTestId("activity-panel");

    fireEvent.click(within(panel).getByRole("button", { name: "Steer" }));
    fireEvent.change(within(panel).getByLabelText("Steer Protocol Reviewer"), {
      target: { value: "Check call ring cursor" },
    });
    fireEvent.click(within(panel).getByRole("button", { name: "Send" }));

    await waitFor(() => {
      expect(commandsOf(bridge, "steer_subagent")).toHaveLength(1);
      expect(commandsOf(bridge, "list_subagents")).toHaveLength(1);
    });

    fireEvent.click(within(panel).getByRole("button", { name: "Stop" }));
    await waitFor(() => {
      expect(commandsOf(bridge, "interrupt_subagent")).toHaveLength(1);
      expect(commandsOf(bridge, "list_subagents")).toHaveLength(2);
    });
  });

  it("polls call rings, handles Accept/60s renewal/End, Decline, missed rings once, and outgoing cancel", async () => {
    vi.useFakeTimers();
    const bridge = new MockCoreBridge();
    render(<App bridge={bridge} />);
    await act(async () => {
      await Promise.resolve();
    });

    // Queue a ring for atlas and advance past 3.5s poll interval.
    bridge.queueSimulatedRing("atlas", {
      call_id: "poll-ring-1",
      title: "atlas Workspace",
      reason: "Polled call ring",
      session_ids: ["sess-main"],
      created_at: 1,
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(3600);
    });

    const pollCmds = commandsOf(bridge, "poll_call_rings");
    expect(pollCmds.length).toBeGreaterThanOrEqual(1);
    expect(screen.getByTestId("call-sheet")).toBeInTheDocument();

    // Accept dispatches answer_conduit_call with hold_s: 300.
    fireEvent.click(screen.getByLabelText("Accept call"));
    await act(async () => {
      await Promise.resolve();
    });
    const answers = commandsOf(bridge, "answer_conduit_call");
    expect(answers[0]).toMatchObject({
      command: "answer_conduit_call",
      gateway_id: "atlas",
      call_id: "poll-ring-1",
      hold_s: 300,
    });
    expect(screen.getByTestId("call-hud")).toBeInTheDocument();

    // Advance 60s -> presence renewal fires while active.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60100);
    });
    expect(commandsOf(bridge, "answer_conduit_call").length).toBeGreaterThanOrEqual(2);
    expect(commandsOf(bridge, "answer_conduit_call")[1]?.hold_s).toBe(300);

    // End active call -> hold_s: 0.
    fireEvent.click(screen.getByLabelText("End call"));
    await act(async () => {
      await Promise.resolve();
    });
    const afterEnd = commandsOf(bridge, "answer_conduit_call");
    expect(afterEnd[afterEnd.length - 1]?.hold_s).toBe(0);

    // Subsequent poll carries `after` cursor from prior call_rings_received.now.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3600);
    });
    const latestPolls = commandsOf(bridge, "poll_call_rings");
    expect(typeof latestPolls[latestPolls.length - 1]?.after).toBe("number");

    // Incoming ring -> Decline dispatches decline_conduit_call outcome: "declined".
    act(() => {
      bridge.simulateIncomingCall({
        call_id: "ring-decline-1",
        gateway_id: "atlas",
        title: "atlas Workspace",
        session_ids: ["sess-main"],
        reason: "Second ring",
      });
    });
    await act(async () => {
      await Promise.resolve();
    });
    fireEvent.click(screen.getByLabelText("Decline call"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(commandsOf(bridge, "decline_conduit_call")[0]).toMatchObject({
      command: "decline_conduit_call",
      call_id: "ring-decline-1",
      outcome: "declined",
    });

    // Settled missed ring is recorded once across repeated polls.
    bridge.queueSimulatedRing("atlas", {
      call_id: "ring-missed-1",
      status: "missed",
      state: "missed",
      session_ids: ["sess-main"],
      created_at: Math.floor(Date.now() / 1000) + 1000,
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3600);
      await vi.advanceTimersByTimeAsync(3600);
    });
    const missedDeclines = commandsOf(bridge, "decline_conduit_call").filter(
      (c) => c.call_id === "ring-missed-1",
    );
    expect(missedDeclines).toHaveLength(1);
    expect(missedDeclines[0]?.outcome).toBe("missed");

    // Outgoing call -> "Calling ..." HUD -> local cancel.
    fireEvent.click(screen.getByLabelText("Start call"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByTestId("call-hud-outgoing")).toBeInTheDocument();
    fireEvent.click(screen.getByLabelText("Cancel call"));
    expect(screen.queryByTestId("call-hud-outgoing")).toBeNull();
  });

  it("disables call buttons when no compatible Conduit-enabled gateway is connected", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.gateways = bundle.snapshot.gateways.map((g) => ({
      ...g,
      conduit_plugin_available: false,
    }));
    const bridge = new MockCoreBridge(bundle.snapshot);
    await renderApp(bridge);

    const callBtn = screen.getByLabelText("Start call");
    expect(callBtn).toBeDisabled();
    expect(callBtn).toHaveAttribute(
      "title",
      "Calls require a connected gateway with the Conduit plugin enabled",
    );
  });
});
