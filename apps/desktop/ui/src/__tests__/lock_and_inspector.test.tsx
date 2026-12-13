import { fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { commandsOf, renderApp } from "../test/renderApp";

describe("Lock screen and right-pane inspector", () => {
  it("locks the app cleanly and unlocks back to the Conduit workspace", async () => {
    const { bridge } = await renderApp();

    fireEvent.click(screen.getByRole("button", { name: "Lock Homies" }));
    expect(await screen.findByRole("heading", { name: "Homies Locked" })).toBeInTheDocument();
    expect(commandsOf(bridge, "lock_app")).toHaveLength(1);

    const passInput = screen.getByLabelText("Local Passcode");
    fireEvent.change(passInput, { target: { value: "homies-local" } });
    fireEvent.click(screen.getByRole("button", { name: "Unlock Homies" }));

    expect(await screen.findByRole("region", { name: "Chat Timeline" })).toBeInTheDocument();
    expect(commandsOf(bridge, "unlock_with_passcode")).toHaveLength(1);
  });

  it("edits group name & member rules in GroupInfoPanel and tails subagents in DirectInspectorPanel", async () => {
    const { bridge } = await renderApp();

    const inspector = screen.getByLabelText("Conversation Inspector");
    const renameInput = within(inspector).getByLabelText("Group name");
    fireEvent.change(renameInput, { target: { value: "Ops Council v2" } });
    fireEvent.click(within(inspector).getByRole("button", { name: "Rename" }));

    expect(commandsOf(bridge, "rename_group")).toHaveLength(1);

    const ruleButtons = within(inspector).getAllByRole("button", { name: "Rules" });
    fireEvent.click(ruleButtons[1]);
    fireEvent.change(within(inspector).getByLabelText("Participation mode"), {
      target: { value: "asked" },
    });
    fireEvent.click(within(inspector).getByRole("button", { name: "Save Rules" }));

    expect(commandsOf(bridge, "update_room_member_choices")).toHaveLength(1);

    const sidebar = screen.getByLabelText("Conversations");
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));
    expect(await within(inspector).findByText("Protocol Reviewer")).toBeInTheDocument();
    fireEvent.click(within(inspector).getByRole("button", { name: "Tail Output" }));
    expect(commandsOf(bridge, "tail_subagent")).toHaveLength(1);
  });
});
