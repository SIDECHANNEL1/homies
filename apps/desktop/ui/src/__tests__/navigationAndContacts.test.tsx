import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../App";
import { MockCoreBridge } from "../ipc/mockBridge";
import { createInitialMockData } from "../ipc/mockData";
import type { CoreCommand } from "../types/core";

afterEach(() => {
  cleanup();
  window.localStorage.removeItem("homies-sidebar-tab");
});

function assertNoDirtyLeakage(root: HTMLElement): void {
  expect(root.textContent ?? "").not.toMatch(/dirty/i);
  const all = root.querySelectorAll<HTMLElement>("*");
  for (const el of all) {
    expect(el.getAttribute("title") ?? "").not.toMatch(/dirty/i);
    expect(el.getAttribute("data-tooltip") ?? "").not.toMatch(/dirty/i);
    expect(el.getAttribute("aria-label") ?? "").not.toMatch(/dirty/i);
  }
}

describe("Combined navigation, Homies directory, unified history, and manual overrides (G2 + G3)", () => {
  it("combines upper All and Chats into one destination without Dirty/DirtyBox copy and restores bottom Homies/Chats selection", async () => {
    const bridge = new MockCoreBridge();
    const { container } = render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "Ops Council" });

    const rail = screen.getByLabelText("Gateways and Views");
    expect(within(rail).queryByLabelText("All conversations")).toBeNull();
    expect(within(rail).queryByLabelText("Direct chats")).toBeNull();
    expect(within(rail).queryByLabelText(/Filter by/i)).toBeNull();

    const primaryNavBtn = within(rail).getByRole("button", { name: "All chats" });
    const groupsNavBtn = within(rail).getByRole("button", { name: "Multiplayer groups" });
    const needsNavBtn = within(rail).getByRole("button", { name: /Needs attention/i });
    expect(primaryNavBtn).toHaveAttribute("aria-pressed", "true");

    const sidebar = screen.getByLabelText("Conversations");
    const homiesTab = within(sidebar).getByRole("tab", { name: "Homies" });
    const chatsTab = within(sidebar).getByRole("tab", { name: "Chats" });
    expect(chatsTab).toHaveAttribute("aria-selected", "true");
    expect(homiesTab).toHaveAttribute("aria-selected", "false");
    assertNoDirtyLeakage(container);

    // Keyboard switch to Homies tab
    fireEvent.keyDown(chatsTab, { key: "ArrowLeft" });
    expect(homiesTab).toHaveAttribute("aria-selected", "true");
    expect(chatsTab).toHaveAttribute("aria-selected", "false");
    expect(within(sidebar).getByRole("button", { name: "atlas Main" })).toBeInTheDocument();
    expect(within(sidebar).getByRole("button", { name: "Research" })).toBeInTheDocument();
    assertNoDirtyLeakage(container);

    // Navigate to Groups -> Needs -> return to primary destination and restore Homies
    fireEvent.click(groupsNavBtn);
    expect(within(sidebar).queryByRole("tablist")).toBeNull();
    expect(within(sidebar).getByText("Ops Council")).toBeInTheDocument();
    expect(within(sidebar).getByText("Nightly Triage")).toBeInTheDocument();
    expect(within(sidebar).queryByText("atlas Workspace")).toBeNull();
    assertNoDirtyLeakage(container);

    fireEvent.click(needsNavBtn);
    expect(within(sidebar).queryByRole("tablist")).toBeNull();
    expect(within(sidebar).getByText("Ops Council")).toBeInTheDocument();
    expect(within(sidebar).getByText("atlas Workspace")).toBeInTheDocument();
    expect(within(sidebar).queryByText("VPS Honcho Check")).toBeNull();
    assertNoDirtyLeakage(container);

    fireEvent.click(primaryNavBtn);
    const restoredHomiesTab = within(sidebar).getByRole("tab", { name: "Homies" });
    expect(restoredHomiesTab).toHaveAttribute("aria-selected", "true");
    expect(within(sidebar).getByRole("button", { name: "Research" })).toBeInTheDocument();

    // Switch back to Chats, leave to Groups, and confirm Chats is restored on return
    fireEvent.click(within(sidebar).getByRole("tab", { name: "Chats" }));
    fireEvent.click(groupsNavBtn);
    fireEvent.click(primaryNavBtn);
    expect(within(sidebar).getByRole("tab", { name: "Chats" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("remembers the selected directory after remount and ignores invalid saved tabs", async () => {
    window.localStorage.setItem("homies-sidebar-tab", "unknown");
    const mount = () => render(<App bridge={new MockCoreBridge()} />);
    const first = mount();
    await screen.findByRole("tab", { name: "Chats", selected: true });
    fireEvent.click(screen.getByRole("tab", { name: "Homies" }));
    first.unmount();
    const second = mount();
    await screen.findByRole("tab", { name: "Homies", selected: true });
    fireEvent.click(screen.getByRole("tab", { name: "Chats" }));
    second.unmount();
    mount();
    await screen.findByRole("tab", { name: "Chats", selected: true });
  });

  it("renders unified history across all gateways in Chats and resolves aliased gateway labels", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.gateways.push(
      {
        ...bundle.snapshot.gateways[0],
        gateway_id: "willow-local",
        display_name: "Local Alias Box",
        instance_id: "inst-willow",
        authority_gateway_id: "auth-willow",
        base_http_url: "http://127.0.0.1:9199",
        loopback: true,
        connected: true,
      },
      {
        ...bundle.snapshot.gateways[0],
        gateway_id: "willow-cloud",
        display_name: "Willow Canonical",
        instance_id: "inst-willow",
        authority_gateway_id: "auth-willow",
        base_http_url: "https://willow.example.test",
        loopback: false,
        connected: true,
      },
    );
    bundle.snapshot.conversations.push({
      ...bundle.snapshot.conversations[2],
      id: "dm:willow-local:sess-alias",
      title: "Alias History Session",
      gateway_id: "willow-local",
      gateway_labels: ["Local Alias Box"],
      participating_gateway_ids: ["willow-local"],
    });

    const bridge = new MockCoreBridge(bundle.snapshot);
    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "Ops Council" });

    const sidebar = screen.getByLabelText("Conversations");
    // Unified history across atlas, maple, boreal, and willow (both groups and direct chats)
    expect(within(sidebar).getByText("Ops Council")).toBeInTheDocument();
    expect(within(sidebar).getByText("Nightly Triage")).toBeInTheDocument();
    expect(within(sidebar).getByText("atlas Workspace")).toBeInTheDocument();
    expect(within(sidebar).getByText("VPS Honcho Check")).toBeInTheDocument();
    expect(within(sidebar).getByText("Alias History Session")).toBeInTheDocument();
    expect(within(sidebar).getByText("Willow Canonical")).toBeInTheDocument();
  });

  it("lists actual agents across connected profiles with alias deduplication and starts chat via typed contact route", async () => {
    const bundle = createInitialMockData();
    bundle.snapshot.open_conversation_id = "dm:boreal:sess-ops";
    // Add two aliases of one Hermes instance: local has an extra distinct 'auditor' profile
    bundle.snapshot.gateways = [
      ...bundle.snapshot.gateways.map((gw) =>
        gw.gateway_id === "atlas"
          ? { ...gw, display_name: "ATLAS-Gateway-Wrapper-Label", instance_id: "inst-atlas" }
          : gw,
      ),
      {
        ...bundle.snapshot.gateways[0],
        gateway_id: "atlas-remote",
        display_name: "ATLAS-Remote-Tunnel-Label",
        instance_id: "inst-atlas",
        base_http_url: "https://atlas.example.test",
        loopback: false,
        connected: true,
        profiles: [
          {
            name: "default",
            display_name: "atlas Main",
            bot_title: "Workstation Lead",
            active: true,
            model: "group/swift",
          },
          {
            name: "auditor",
            display_name: "Security Auditor",
            bot_title: "AppSec",
            active: false,
            model: "claude-sonnet-4",
          },
        ],
      },
    ];

    const bridge = new MockCoreBridge(bundle.snapshot);
    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "VPS Honcho Check" });

    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByRole("tab", { name: "Homies" }));

    // Gateway labels are never rendered as agent identities
    expect(within(sidebar).queryByText("ATLAS-Gateway-Wrapper-Label")).toBeNull();
    expect(within(sidebar).queryByText("ATLAS-Remote-Tunnel-Label")).toBeNull();

    // Shared 'default' profile across inst-atlas aliases appears once, while distinct profiles & endpoints remain
    expect(within(sidebar).getAllByRole("button", { name: "atlas Main" })).toHaveLength(1);
    expect(within(sidebar).getByRole("button", { name: "Research" })).toBeInTheDocument();
    expect(within(sidebar).getByRole("button", { name: "Security Auditor" })).toBeInTheDocument();
    expect(within(sidebar).getByRole("button", { name: "Maple Win" })).toBeInTheDocument();
    expect(within(sidebar).getByRole("button", { name: "VPS Core" })).toBeInTheDocument();

    // Clicking 'Research' invokes explicit contact route on loopback atlas (which owns 'research')
    fireEvent.click(within(sidebar).getByRole("button", { name: "Research" }));
    // Rapid second click on the same Homie contact does not create a duplicate session
    fireEvent.click(within(sidebar).getByRole("button", { name: "Research" }));

    const composer = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    expect(document.activeElement).toBe(composer);
    await screen.findByRole("heading", { name: "Research" });

    await waitFor(() => {
      const creates = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(1);
      expect(creates[0]).toMatchObject({
        command: "create_direct_chat",
        gateway_id: "atlas",
        profile: "research",
        model: "gemini-2.5-pro",
      });
    });

    // Clicking 'atlas Main' routes through preferred non-loopback alias 'atlas-remote'
    fireEvent.click(within(sidebar).getByRole("button", { name: "atlas Main" }));
    await screen.findByRole("heading", { name: "atlas Main" });
    await waitFor(() => {
      const creates = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(2);
      expect(creates[1]).toMatchObject({
        command: "create_direct_chat",
        gateway_id: "atlas-remote",
        profile: "default",
        model: "group/swift",
      });
    });
  });

  it("preserves explicit manual route with agent/model overrides and unrelated rail/sidebar controls", async () => {
    const bridge = new MockCoreBridge();
    render(<App bridge={bridge} />);
    await screen.findByRole("heading", { name: "Ops Council" });

    // Open explicit manual New 1:1 Chat modal via sidebar '+' button
    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByRole("button", { name: "New 1:1 Chat" }));

    const dialog = screen.getByRole("dialog", { name: "New 1:1 Chat" });
    fireEvent.click(within(dialog).getByRole("radio", { name: /Research/i }));

    const modelSelect = within(dialog).getByLabelText("Model") as HTMLSelectElement;
    // Fast non-reasoning model hides reasoning effort override
    fireEvent.change(modelSelect, { target: { value: "gemini-2.5-flash" } });
    expect(within(dialog).queryByLabelText("Reasoning effort")).toBeNull();

    // Reasoning model reveals reasoning effort override
    fireEvent.change(modelSelect, { target: { value: "claude-opus-4" } });
    const effortSelect = within(dialog).getByLabelText("Reasoning effort") as HTMLSelectElement;
    fireEvent.change(effortSelect, { target: { value: "high" } });
    fireEvent.change(within(dialog).getByLabelText("Chat title"), {
      target: { value: "Manual Spec Review" },
    });

    fireEvent.click(within(dialog).getByRole("button", { name: "Start chat" }));

    await waitFor(() => {
      const creates = bridge.dispatchedCommands.filter(
        (c): c is Extract<CoreCommand, { command: "create_direct_chat" }> =>
          c.command === "create_direct_chat",
      );
      expect(creates).toHaveLength(1);
      expect(creates[0]).toMatchObject({
        command: "create_direct_chat",
        gateway_id: "atlas",
        profile: "research",
        title: "Manual Spec Review",
        model: "claude-opus-4",
        reasoning_effort: "high",
      });
    });
    expect(screen.queryByRole("dialog", { name: "New 1:1 Chat" })).toBeNull();

    // Preserve Manage Gateways callback, group creation shortcut, theme cycle, and lock
    const rail = screen.getByLabelText("Gateways and Views");
    fireEvent.click(within(rail).getByRole("button", { name: "Manage Gateways" }));
    const settings = screen.getByRole("dialog", { name: "Settings" });
    expect(within(settings).getByRole("tabpanel", { name: "Gateways settings" })).toBeInTheDocument();
    fireEvent.keyDown(settings, { key: "n", metaKey: true, shiftKey: true });
    expect(screen.getAllByRole("dialog")).toEqual([settings]);
    fireEvent.keyDown(settings, { key: "Escape" });
    expect(settings).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: "n", metaKey: true, shiftKey: true });
    expect(screen.getByRole("dialog", { name: "New Multiplayer Group" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });

    const beforeTheme = document.documentElement.dataset.theme;
    fireEvent.click(within(rail).getByRole("button", { name: /^Theme:/i }));
    expect(document.documentElement.dataset.theme).not.toBe(beforeTheme);

    fireEvent.click(within(rail).getByRole("button", { name: "Lock Homies" }));
    await waitFor(() => {
      expect(bridge.dispatchedCommands.some((c) => c.command === "lock_app")).toBe(true);
    });
  });
});
