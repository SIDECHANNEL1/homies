import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { useWindowDragRegions } from "../hooks/useWindowDragRegions";
import * as bridgeModule from "../ipc/bridge";
import { MockCoreBridge } from "../ipc/mockBridge";
import { renderApp } from "../test/renderApp";
import { readStyleSheet } from "../test/readStyleSheets";

function simulateTauriRuntime(): void {
  vi.spyOn(bridgeModule, "isTauriEnvironment").mockReturnValue(true);
}

function DragRegionProbe({ step = 0 }: { step?: number }) {
  useWindowDragRegions();
  return (
    <header className="timeline-header" data-testid="probe-header" data-step={step}>
      <span>Probe title</span>
      <button type="button">Probe action</button>
      <span data-no-drag data-testid="probe-chip">
        Tag
      </span>
    </header>
  );
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Rich Markdown, Gateway Composer Popover, Burst Bubbles & Zero-Header Shell", () => {
  it("renders zero empty header drag bar and hosts the window controls in the single rail island", async () => {
    const bridge = new MockCoreBridge();
    const { container } = await renderApp(bridge);
    expect(screen.getByLabelText("Homies mark")).toBeInTheDocument();

    expect(container.querySelector(".window-drag-bar")).toBeNull();
    expect(container.querySelector(".window-controls-island")).toBeNull();
    expect(container.querySelector('[data-glass-island="window-controls"]')).toBeNull();
    expect(container.querySelector(".homies-root")).not.toHaveAttribute("data-tauri-drag-region");
    expect(container.querySelector(".homies-shell")).not.toHaveAttribute("data-tauri-drag-region");

    const railCol = container.querySelector(".rail-column");
    expect(railCol).not.toBeNull();
    expect(railCol?.children).toHaveLength(1);
    expect(railCol?.querySelectorAll('[data-glass-layer="1"]')).toHaveLength(1);

    const rail = railCol?.firstElementChild;
    expect(rail).toHaveClass("pane-rail");
    expect(rail).toHaveAttribute("data-glass-island", "rail");

    const strip = rail?.querySelector("[data-window-drag-strip]");
    expect(strip).not.toBeNull();
    expect(rail?.firstElementChild).toBe(strip);
    expect(strip).toHaveClass("rail-drag-strip");
    expect(strip).toHaveAttribute("data-tauri-drag-region");
    expect(strip).not.toHaveAttribute("data-glass-island");
    expect(strip).not.toHaveAttribute("data-glass-layer");
    expect(strip?.childElementCount).toBe(0);
    expect(within(rail as HTMLElement).getAllByRole("button").length).toBeGreaterThan(4);
  });

  it("reserves the traffic-light strip inside the rail only for the macOS overlay title bar", async () => {
    const layoutCss = await readStyleSheet("layout.css");
    const paneRail = layoutCss.match(/\n\.pane-rail\s*\{([^}]*)\}/);
    expect(paneRail?.[1]).toMatch(/position:\s*relative/);

    const overlayRail = layoutCss.match(
      /:root\[data-macos-overlay="true"\] \.pane-rail\s*\{([^}]*)\}/,
    );
    expect(overlayRail?.[1]).toMatch(/padding-top:\s*var\(--window-controls-strip\)/);
    expect(layoutCss).toMatch(/--window-controls-strip:\s*36px/);

    const strip = layoutCss.match(/\n\.rail-drag-strip\s*\{([^}]*)\}/);
    expect(strip?.[1]).toMatch(/display:\s*none/);
    expect(strip?.[1]).toMatch(/-webkit-app-region:\s*drag/);
    expect(layoutCss).toMatch(
      /\.pane-rail :is\(button, input, a, \[role="button"\], \[data-no-drag\]\)\s*\{\s*-webkit-app-region:\s*no-drag/,
    );
    expect(layoutCss).not.toMatch(/\.floating-chat-shell \.window-controls-island/);
    expect(layoutCss).not.toMatch(/\.rail-column\s*\{[^}]*gap:/);
  });

  it("makes the sidebar and chat headers window drag regions in Tauri without capturing their controls", async () => {
    simulateTauriRuntime();
    const bridge = new MockCoreBridge();
    const { container } = await renderApp(bridge);

    const sidebarHeader = container.querySelector(".pane-sidebar .pane-header");
    expect(sidebarHeader).toHaveAttribute("data-tauri-drag-region", "deep");

    const header = screen.getByTestId("timeline-header");
    fireEvent.mouseDown(within(header).getByRole("heading", { level: 1 }));
    expect(header).toHaveAttribute("data-tauri-drag-region", "deep");
    const controls = within(header).getAllByRole("button");
    expect(controls.length).toBeGreaterThan(0);
    fireEvent.mouseDown(controls[0]);
    for (const control of controls) {
      expect(control).not.toHaveAttribute("data-tauri-drag-region");
    }

    const composer = await screen.findByLabelText("Message composer");
    fireEvent.mouseDown(composer);
    expect(composer.closest("[data-tauri-drag-region]")).toBeNull();
    const messages = container.querySelector(".timeline-messages");
    expect(messages).not.toBeNull();
    fireEvent.mouseDown(messages as Element);
    expect(messages?.closest("[data-tauri-drag-region]")).toBeNull();

    const layoutCss = await readStyleSheet("layout.css");
    const noDrag = "button, input, a, [role=\"button\"], [data-no-drag]";
    expect(layoutCss).toContain(`.pane-header :is(${noDrag})`);
    expect(layoutCss).toContain(`.timeline-header :is(${noDrag})`);
    expect(layoutCss).toMatch(
      /\.timeline-messages,\s*\.composer-island\s*\{\s*-webkit-app-region:\s*no-drag/,
    );
  });

  it("opts [data-no-drag] descendants out of a header drag region in Tauri", async () => {
    simulateTauriRuntime();
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    const header = screen.getByTestId("timeline-header");
    const chip = document.createElement("span");
    chip.setAttribute("data-no-drag", "");
    header.appendChild(chip);
    fireEvent.mouseDown(chip);

    expect(chip).toHaveAttribute("data-tauri-drag-region", "false");
    expect(header).toHaveAttribute("data-tauri-drag-region", "deep");
    chip.remove();
  });

  it("registers one capture listener across re-renders in Tauri and acts as a no-op on the web", async () => {
    const addSpy = vi.spyOn(document, "addEventListener");
    const removeSpy = vi.spyOn(document, "removeEventListener");

    // Web environment (no window.__TAURI_INTERNALS__): zero listeners and no DOM attribute mutation.
    const webProbe = render(<DragRegionProbe step={1} />);
    const webCaptureCalls = addSpy.mock.calls.filter(
      ([type, , options]) => type === "mousedown" && options === true,
    );
    expect(webCaptureCalls).toHaveLength(0);

    const webHeader = screen.getByTestId("probe-header");
    const webChip = screen.getByTestId("probe-chip");
    fireEvent.mouseDown(webChip);
    expect(webHeader).not.toHaveAttribute("data-tauri-drag-region");
    expect(webChip).not.toHaveAttribute("data-tauri-drag-region");
    webProbe.unmount();

    await renderApp(new MockCoreBridge());
    const appWebHeader = screen.getByTestId("timeline-header");
    fireEvent.mouseDown(within(appWebHeader).getByRole("heading", { level: 1 }));
    expect(appWebHeader).not.toHaveAttribute("data-tauri-drag-region");
    cleanup();

    // Tauri environment: single capture listener across multiple re-renders, cleaned up on unmount.
    simulateTauriRuntime();
    addSpy.mockClear();
    removeSpy.mockClear();

    const tauriProbe = render(<DragRegionProbe step={1} />);
    tauriProbe.rerender(<DragRegionProbe step={2} />);
    tauriProbe.rerender(<DragRegionProbe step={3} />);

    const tauriAddCalls = addSpy.mock.calls.filter(
      ([type, , options]) => type === "mousedown" && options === true,
    );
    expect(tauriAddCalls).toHaveLength(1);

    const tauriHeader = screen.getByTestId("probe-header");
    const tauriChip = screen.getByTestId("probe-chip");
    const tauriBtn = within(tauriHeader).getByRole("button", { name: "Probe action" });
    fireEvent.mouseDown(tauriBtn);
    expect(tauriHeader).toHaveAttribute("data-tauri-drag-region", "deep");
    expect(tauriBtn).not.toHaveAttribute("data-tauri-drag-region");
    fireEvent.mouseDown(tauriChip);
    expect(tauriChip).toHaveAttribute("data-tauri-drag-region", "false");

    tauriProbe.unmount();
    const tauriRemoveCalls = removeSpy.mock.calls.filter(
      ([type, listener, options]) =>
        type === "mousedown" && listener === tauriAddCalls[0]?.[1] && options === true,
    );
    expect(tauriRemoveCalls).toHaveLength(1);
  });

  it("keeps the floating chat window to one island with no separate controls capsule", async () => {
    simulateTauriRuntime();
    const bridge = new MockCoreBridge();
    const { container } = render(
      <App bridge={bridge} floatingConversationId="room:conduit-ops-council" />,
    );
    const shell = await screen.findByTestId("floating-chat-window");
    await screen.findByRole("region", { name: "Chat Timeline" });

    expect(container.querySelector(".window-controls-island")).toBeNull();
    expect(container.querySelector('[data-glass-island="window-controls"]')).toBeNull();
    expect(shell.firstElementChild).toHaveClass("timeline-stage");
    expect(shell.querySelectorAll(':scope > [data-glass-layer="1"]')).toHaveLength(1);

    const header = within(shell).getByTestId("timeline-header");
    const stage = shell.firstElementChild as HTMLElement;
    const chrome = stage?.querySelector(":scope > .timeline-chrome");
    expect(chrome?.firstElementChild).toBe(header);
    fireEvent.mouseDown(header);
    expect(header).toHaveAttribute("data-tauri-drag-region", "deep");

    expect(await readStyleSheet("layout.css")).toMatch(
      /:root\[data-macos-overlay="true"\] \.floating-chat-shell \.timeline-chrome\s*\{[^}]*padding-left:\s*var\(--rail-width\)/,
    );
  });

  it("renders markdown code blocks, tables, lists, and mentions inside message bubbles", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    const composer = await screen.findByLabelText("Message composer");
    const mdSample = [
      "## Architecture Notes",
      "",
      "- Step one with `inline_code` and @alpha",
      "",
      "```rust",
      "pub fn ping() -> bool { true }",
      "```",
      "",
      "| Layer | Role |",
      "| --- | --- |",
      "| Glass | Optical refraction |",
    ].join("\n");

    fireEvent.change(composer, { target: { value: mdSample } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    const timeline = screen.getByRole("region", { name: "Chat Timeline" });
    expect(
      await within(timeline).findByRole("heading", { level: 2, name: "Architecture Notes" }),
    ).toBeTruthy();
    expect(within(timeline).getByText("inline_code")).toBeTruthy();
    expect(within(timeline).getByText("pub fn ping() -> bool { true }")).toBeTruthy();
    expect(within(timeline).getByText("Optical refraction")).toBeTruthy();
    expect(within(timeline).getByText("@alpha")).toBeTruthy();
  });

  it("opens the image viewer from an inline markdown image", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    const composer = await screen.findByLabelText("Message composer");
    fireEvent.change(composer, {
      target: { value: "![diagram](https://example.com/diagram.png)" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    const timeline = screen.getByRole("region", { name: "Chat Timeline" });
    const image = await within(timeline).findByAltText("diagram");
    fireEvent.click(image);

    const viewer = await screen.findByRole("dialog", { name: "diagram" });
    expect(within(viewer).getByRole("button", { name: "Close image viewer" })).toBeTruthy();
    expect(within(viewer).getByText("Zoom")).toBeTruthy();
  });

  it("hides 1:1 model selector in groups and dispatches per-gateway config from ComposerControls", async () => {
    const bridge = new MockCoreBridge();
    await renderApp(bridge);

    expect(screen.queryByLabelText("Model and reasoning settings")).toBeNull();

    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));

    const trigger = await screen.findByLabelText("Model and reasoning settings");
    fireEvent.click(trigger);

    const sheet = await screen.findByRole("dialog", { name: "Gateway model and reasoning selector" });
    fireEvent.click(within(sheet).getByRole("option", { name: /claude-sonnet-4/i }));
    const medBtn = within(sheet).getByRole("button", { name: "Med" });
    fireEvent.click(medBtn);
    expect(medBtn.getAttribute("aria-pressed")).toBe("true");

    const configCmds = bridge.dispatchedCommands.filter((c) => c.command === "set_session_config");
    expect(configCmds).toContainEqual(
      expect.objectContaining({
        command: "set_session_config",
        conversation_id: "dm:atlas:sess-main",
        model: "claude-sonnet-4",
        provider: "anthropic",
      }),
    );
    expect(configCmds).toContainEqual(
      expect.objectContaining({
        command: "set_session_config",
        conversation_id: "dm:atlas:sess-main",
        reasoning_effort: "medium",
      }),
    );

    const composer = screen.getByLabelText("Message composer");
    fireEvent.change(composer, { target: { value: "Run verification" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    const timeline = screen.getByRole("region", { name: "Chat Timeline" });
    await within(timeline).findByText("Run verification");
    const sendCmd = bridge.dispatchedCommands.find((c) => c.command === "send_message");
    expect(sendCmd).toMatchObject({
      command: "send_message",
      text: "Run verification",
      model: "claude-sonnet-4",
      reasoning_effort: "medium",
    });
  });

  it("groups consecutive same-sender bursts and only gives a curved tail to single/last bubbles", async () => {
    const bridge = new MockCoreBridge();
    const { container } = await renderApp(bridge);

    const composer = await screen.findByLabelText("Message composer");
    const timeline = screen.getByRole("region", { name: "Chat Timeline" });

    fireEvent.change(composer, { target: { value: "First burst message" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await within(timeline).findByText("First burst message");

    fireEvent.change(composer, { target: { value: "Second burst message" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await within(timeline).findByText("Second burst message");

    expect(container.querySelector(".msg-bubble.burst-first.outgoing")).not.toBeNull();
    expect(container.querySelector(".msg-bubble.burst-last.outgoing")).not.toBeNull();
    const firstTails = container.querySelectorAll(".msg-bubble.burst-first .msg-tail");
    const lastTails = container.querySelectorAll(".msg-bubble.burst-last .msg-tail");
    expect(firstTails.length).toBe(0);
    expect(lastTails.length).toBe(1);
  });
});
