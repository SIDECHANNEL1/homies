import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { commandsOf, renderApp } from "../test/renderApp";

describe("Multiplayer @mentions, IME guard, waiting cards, and modals", () => {
  it("supports @mention autocomplete and blocks submission during IME composition", async () => {
    const { bridge } = await renderApp();

    const composerInput = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(composerInput, { target: { value: "@" } });

    const listbox = await screen.findByRole("listbox", { name: "Mention bot suggestions" });
    expect(within(listbox).getByText("@atlas")).toBeInTheDocument();
    fireEvent.change(composerInput, { target: { value: "@m" } });
    expect(within(listbox).queryByText("@atlas")).toBeNull();
    expect(within(listbox).getByText("@maple")).toBeInTheDocument();

    fireEvent.click(within(listbox).getByText("@maple"));
    expect(composerInput.value).toBe("@maple ");

    fireEvent.keyDown(composerInput, {
      key: "Enter",
      keyCode: 229,
      isComposing: true,
    });
    expect(commandsOf(bridge, "send_message")).toHaveLength(0);

    fireEvent.keyDown(composerInput, { key: "Enter" });
    const timeline = screen.getByRole("region", { name: "Chat Timeline" });
    const mentions = await within(timeline).findAllByText("@maple");
    expect(mentions.length).toBeGreaterThanOrEqual(3);
    expect(commandsOf(bridge, "send_message")).toHaveLength(1);
  });

  it("responds to inline approval and clarify waiting cards", async () => {
    const { bridge } = await renderApp();

    const approvalCard = await screen.findByRole("region", {
      name: "Member approval in Ops Council",
    });
    fireEvent.click(within(approvalCard).getByRole("button", { name: "once" }));
    expect(commandsOf(bridge, "respond_waiting")).toHaveLength(1);
    expect(
      screen.queryByRole("region", { name: "Member approval in Ops Council" }),
    ).not.toBeInTheDocument();

    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));
    const clarifyCard = await screen.findByRole("region", {
      name: "Select release build target",
    });
    fireEvent.click(within(clarifyCard).getByRole("button", { name: "arm64 only" }));
    expect(commandsOf(bridge, "respond_waiting")).toHaveLength(2);
  });

  it("creates a cross-gateway multiplayer group and imports a conduit://connect URI", async () => {
    const { bridge } = await renderApp();

    fireEvent.click(screen.getByRole("button", { name: "New Multiplayer Group" }));
    const groupDialog = await screen.findByRole("dialog", { name: "New Multiplayer Group" });
    fireEvent.change(within(groupDialog).getByLabelText("Group Name"), {
      target: { value: "Release War Room" },
    });

    const checkboxes = within(groupDialog).getAllByRole("checkbox");
    fireEvent.click(checkboxes[0]);
    fireEvent.click(checkboxes[1]);
    fireEvent.click(within(groupDialog).getByRole("button", { name: "Create Group" }));

    expect(commandsOf(bridge, "create_group")).toHaveLength(1);
    const sidebar = screen.getByLabelText("Conversations");
    expect(await within(sidebar).findByText("Release War Room")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Manage Gateways" }));
    const gwDialog = await screen.findByRole("dialog", { name: "Settings" });
    fireEvent.click(within(gwDialog).getByRole("button", { name: "Import Link" }));
    fireEvent.change(within(gwDialog).getByLabelText("Conduit connect URI"), {
      target: { value: "conduit://connect?url=https%3A%2F%2Fedge.example&username=operator&password=pw" },
    });
    fireEvent.change(within(gwDialog).getByLabelText("Import display name"), {
      target: { value: "Imported Edge" },
    });
    fireEvent.click(within(gwDialog).getByRole("button", { name: "Import & Connect" }));

    expect(await within(gwDialog).findByRole("article", { name: "Gateway Imported Edge" })).toBeInTheDocument();
    expect(commandsOf(bridge, "import_conduit_uri")).toHaveLength(1);

    fireEvent.click(within(gwDialog).getByRole("button", { name: "Auto-Import Local" }));
    const local = await within(gwDialog).findByRole("article", { name: "Gateway Willow" });
    expect(commandsOf(bridge, "auto_import_local")).toHaveLength(1);

    fireEvent.click(within(local).getByRole("button", { name: "Re-auth" }));
    const passField = within(local).getByLabelText("New password or token for Willow");
    fireEvent.change(passField, { target: { value: "demo-secret-123" } });
    fireEvent.click(within(local).getByRole("button", { name: "Verify & Save" }));
    expect(commandsOf(bridge, "update_gateway_secret")).toHaveLength(1);
    expect(await within(local).findByRole("button", { name: "Disconnect" })).toBeInTheDocument();
  });
});
