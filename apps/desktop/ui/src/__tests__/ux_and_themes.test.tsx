import { act, fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderApp } from "../test/renderApp";

describe("Monochrome themes, icon-only tabs, and UX dismissal behavior", () => {
  it("cycles through dark, black (OLED), glass, and light themes and persists choice", async () => {
    window.localStorage.removeItem("homies-theme");
    await renderApp();

    const themeBtn = screen.getByRole("button", { name: /Theme: .* \(click to switch\)/ });
    // Default theme when unset is dark
    expect(document.documentElement.dataset.theme).toBe("dark");

    // Dark -> Black (OLED)
    fireEvent.click(themeBtn);
    expect(document.documentElement.dataset.theme).toBe("black");
    expect(window.localStorage.getItem("homies-theme")).toBe("black");

    // Black -> Glass (independent uncolored Liquid Glass theme)
    fireEvent.click(themeBtn);
    expect(document.documentElement.dataset.theme).toBe("glass");
    expect(window.localStorage.getItem("homies-theme")).toBe("glass");

    // Glass -> Light
    fireEvent.click(themeBtn);
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(window.localStorage.getItem("homies-theme")).toBe("light");

    // Light -> Dark
    fireEvent.click(themeBtn);
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(window.localStorage.getItem("homies-theme")).toBe("dark");
  });

  it("renders icon-only rail scope tabs without visible text labels and keeps numeric badge on Needs", async () => {
    await renderApp();

    const rail = screen.getByLabelText("Gateways and Views");
    const allChatsTab = within(rail).getByRole("button", { name: "All chats" });
    const groupsTab = within(rail).getByRole("button", { name: "Multiplayer groups" });
    const needsTab = within(rail).getByRole("button", { name: /Needs attention/ });

    expect(within(rail).queryByRole("button", { name: "All conversations" })).toBeNull();
    expect(within(rail).queryByRole("button", { name: "Direct chats" })).toBeNull();
    expect(allChatsTab.textContent?.trim()).toBe("");
    expect(groupsTab.textContent?.trim()).toBe("");
    // Needs tab only contains numeric badge ("2"), no text label
    expect(needsTab.textContent?.trim()).toBe("2");
    expect(allChatsTab.querySelector("svg")?.getAttribute("width")).toBe("21");

    const sidebar = screen.getByLabelText("Conversations");
    const modeSwitch = within(sidebar).getByRole("tablist", { name: "Conversations and agents" });
    expect(within(modeSwitch).getByRole("tab", { name: "Chats" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(within(modeSwitch).getByRole("tab", { name: "Homies" })).toHaveAttribute(
      "aria-selected",
      "false",
    );

    fireEvent.click(groupsTab);
    expect(
      within(sidebar).queryByRole("tablist", { name: "Conversations and agents" }),
    ).toBeNull();

    fireEvent.click(allChatsTab);
    expect(
      within(sidebar).getByRole("tablist", { name: "Conversations and agents" }),
    ).toBeInTheDocument();
  });

  it("toggles Command Palette with Cmd+K, dismisses on backdrop click, ignores inside-to-outside drag, and supports theme switching", async () => {
    await renderApp();

    // The global shortcut is bound in an effect after the first snapshot renders. Give a slow
    // CI runner one macrotask to flush those effects before synthesising the chord, and allow
    // the dialog more than the default second to appear.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const paletteTimeout = { timeout: 5000 };

    fireEvent.keyDown(window, { key: "k", metaKey: true });
    const palette = await screen.findByRole(
      "dialog",
      { name: "Command Palette" },
      paletteTimeout,
    );
    expect(palette).toBeInTheDocument();

    // Dragging from inside palette search input onto backdrop must NOT close
    const input = within(palette).getByLabelText("Command palette search");
    fireEvent.mouseDown(input);
    fireEvent.click(palette);
    expect(screen.getByRole("dialog", { name: "Command Palette" })).toBeInTheDocument();

    // Clicking directly on backdrop acts like Escape
    fireEvent.mouseDown(palette);
    fireEvent.click(palette);
    expect(screen.queryByRole("dialog", { name: "Command Palette" })).not.toBeInTheDocument();

    // Second Cmd+K toggles open and then closed
    fireEvent.keyDown(window, { key: "k", metaKey: true });
    const reopened = await screen.findByRole(
      "dialog",
      { name: "Command Palette" },
      paletteTimeout,
    );
    fireEvent.keyDown(window, { key: "k", metaKey: true });
    expect(reopened).not.toBeInTheDocument();

    // Theme command inside palette switches to Black (OLED)
    fireEvent.keyDown(window, { key: "k", metaKey: true });
    const paletteAgain = await screen.findByRole(
      "dialog",
      { name: "Command Palette" },
      paletteTimeout,
    );
    fireEvent.click(within(paletteAgain).getByText("Switch Theme: Black (OLED)"));
    expect(document.documentElement.dataset.theme).toBe("black");
    expect(screen.queryByRole("dialog", { name: "Command Palette" })).not.toBeInTheDocument();
  });

  it("dismisses Gateway Manager, New Chat, and New Group modals when clicking outside on backdrop", async () => {
    await renderApp();

    fireEvent.click(screen.getByRole("button", { name: "Manage Gateways" }));
    const gwDialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(within(gwDialog).getByRole("tabpanel", { name: "Gateways settings" })).toBeInTheDocument();
    fireEvent.mouseDown(gwDialog);
    fireEvent.click(gwDialog);
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "New 1:1 Chat" }));
    const chatDialog = await screen.findByRole("dialog", { name: "New 1:1 Chat" });
    fireEvent.mouseDown(chatDialog);
    fireEvent.click(chatDialog);
    expect(screen.queryByRole("dialog", { name: "New 1:1 Chat" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "New Multiplayer Group" }));
    const groupDialog = await screen.findByRole("dialog", { name: "New Multiplayer Group" });
    fireEvent.mouseDown(groupDialog);
    fireEvent.click(groupDialog);
    expect(screen.queryByRole("dialog", { name: "New Multiplayer Group" })).not.toBeInTheDocument();
  });

  it("dismisses @mention popover on outside click and shows Copied feedback on message copy", async () => {
    await renderApp();

    const composerInput = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    fireEvent.change(composerInput, { target: { value: "@m" } });
    expect(await screen.findByRole("listbox", { name: "Mention bot suggestions" })).toBeInTheDocument();

    // Clicking outside composer dismisses popover
    fireEvent.mouseDown(screen.getByLabelText("Conversations"));
    expect(screen.queryByRole("listbox", { name: "Mention bot suggestions" })).not.toBeInTheDocument();

    // Copy action shows "Copied"
    const copyButtons = screen.getAllByRole("button", { name: "Copy" });
    fireEvent.click(copyButtons[0]);
    expect(await screen.findByRole("button", { name: "Copied" })).toBeInTheDocument();
  });

  it("renders approval sheet without AI-slop left-border prompt cards and orders Deny before Once", async () => {
    await renderApp();

    const approval = await screen.findByRole("region", {
      name: "Member approval in Ops Council",
    });
    expect(approval.classList.contains("approval-sheet")).toBe(true);
    expect(approval.classList.contains("prompt-card")).toBe(false);
    expect(within(approval).getByText(/Command approval/)).toBeInTheDocument();

    const buttons = within(approval).getAllByRole("button");
    expect(buttons[0]).toHaveTextContent("deny");
    expect(buttons[1]).toHaveTextContent("once");
  });
});
