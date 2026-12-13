import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../App";
import { MockCoreBridge } from "../ipc/bridge";
import { renderApp } from "../test/renderApp";

describe("Homies Conduit multi-gateway shell", () => {
  afterEach(() => {
    window.localStorage.removeItem("homies-sidebar-tab");
  });

  it("shows conversations across all gateways on one screen and filters via merged navigation", async () => {
    await renderApp();

    const sidebar = screen.getByLabelText("Conversations");
    expect(within(sidebar).getByText("Ops Council")).toBeInTheDocument();
    expect(within(sidebar).getByText("Nightly Triage")).toBeInTheDocument();
    expect(within(sidebar).getByText("atlas Workspace")).toBeInTheDocument();
    expect(within(sidebar).getByText("VPS Honcho Check")).toBeInTheDocument();

    const searchInput = within(sidebar).getByLabelText("Search conversations");
    fireEvent.change(searchInput, { target: { value: "boreal" } });

    expect(within(sidebar).getByText("Nightly Triage")).toBeInTheDocument();
    expect(within(sidebar).getByText("VPS Honcho Check")).toBeInTheDocument();
    expect(within(sidebar).queryByText("atlas Workspace")).not.toBeInTheDocument();

    fireEvent.change(searchInput, { target: { value: "" } });
    expect(within(sidebar).getByText("atlas Workspace")).toBeInTheDocument();

    const rail = screen.getByLabelText("Gateways and Views");
    fireEvent.click(within(rail).getByRole("button", { name: "Multiplayer groups" }));
    expect(within(sidebar).getByText("Ops Council")).toBeInTheDocument();
    expect(within(sidebar).queryByText("atlas Workspace")).not.toBeInTheDocument();

    fireEvent.click(within(rail).getByRole("button", { name: "All chats" }));
    fireEvent.click(within(sidebar).getByRole("tab", { name: "Homies" }));
    expect(within(sidebar).getByRole("button", { name: "atlas Main" })).toBeInTheDocument();
    expect(within(sidebar).getByRole("button", { name: "VPS Core" })).toBeInTheDocument();
  });

  it("displays SUBJECT BRIDGE notice when viewing a bridged member copy room", async () => {
    await renderApp();

    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByText("Nightly Triage"));

    const timeline = screen.getByRole("region", { name: "Chat Timeline" });
    expect(await within(timeline).findByText("BRIDGE COPY")).toBeInTheDocument();
    expect(within(timeline).getByText("SUBJECT BRIDGE")).toBeInTheDocument();
  });

  it("opens Cmd+K palette and Cmd+F in-chat search, plus supports detached floating window mode", async () => {
    await renderApp();

    fireEvent.keyDown(window, { key: "k", metaKey: true });
    const palette = await screen.findByRole("dialog", { name: "Command Palette" });
    expect(within(palette).getByText("atlas Workspace")).toBeInTheDocument();
    fireEvent.click(within(palette).getByText("atlas Workspace"));

    const timeline = screen.getByRole("region", { name: "Chat Timeline" });
    expect(await within(timeline).findByRole("heading", { name: "atlas Workspace" })).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "f", metaKey: true });
    const searchInput = await screen.findByLabelText("Search in chat");
    fireEvent.change(searchInput, { target: { value: "clippy" } });
    expect(within(timeline).getByText("1 matches")).toBeInTheDocument();

    const floatingBridge = new MockCoreBridge();
    render(<App bridge={floatingBridge} floatingConversationId="room:conduit-ops-council" />);
    const floatingHeading = await screen.findAllByRole("heading", { name: "Ops Council" });
    expect(floatingHeading.length).toBeGreaterThanOrEqual(1);
    expect(screen.getByRole("button", { name: "Pin Top" })).toBeInTheDocument();
  });
});
