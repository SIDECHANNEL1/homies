import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import { App } from "../App";
import { MockCoreBridge } from "../ipc/mockBridge";

describe("SettingsView & Gateway Management", () => {
  beforeEach(() => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    document.documentElement.dataset.theme = "dark";
    document.documentElement.dataset.renderMode = "standard";
    delete document.documentElement.dataset.reduceMotion;
    delete document.documentElement.dataset.reduceTransparency;
  });

  it("opens via rail, command palette, and Cmd/Ctrl+, avoids Cmd+F conflicts, layers Escape, and restores focus", async () => {
    const user = userEvent.setup();
    const bridge = new MockCoreBridge();
    render(<App bridge={bridge} />);

    const railSettingsBtn = await screen.findByRole("button", { name: "Open Settings" });
    railSettingsBtn.focus();
    await user.click(railSettingsBtn);

    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(dialog).toBeInTheDocument();

    // Cmd+F inside Settings focuses Settings search without opening background in-chat search.
    fireEvent.keyDown(dialog, { key: "f", metaKey: true });
    const settingsSearch = screen.getByRole("textbox", { name: "Search settings" });
    expect(document.activeElement).toBe(settingsSearch);
    expect(screen.queryByPlaceholderText(/search in conversation/i)).not.toBeInTheDocument();

    // Layered Escape: first clears active search query, second closes Settings and restores focus to opener.
    await user.type(settingsSearch, "atlas");
    expect(settingsSearch).toHaveValue("atlas");
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(settingsSearch).toHaveValue("");
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeInTheDocument();

    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();
    });
    expect(document.activeElement).toBe(railSettingsBtn);

    // Opens via Cmd+, shortcut.
    fireEvent.keyDown(window, { key: ",", metaKey: true });
    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Close settings" }));

    // Opens Appearance directly from Command Palette (Cmd+K).
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const paletteInput = await screen.findByRole("textbox", { name: "Command palette search" });
    await user.type(paletteInput, "Appearance");
    await user.click(screen.getByRole("option", { name: /Appearance & Motion Settings/i }));
    const reopened = await screen.findByRole("dialog", { name: "Settings" });
    expect(within(reopened).getByRole("tab", { name: "Appearance" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("applies real Appearance controls for theme, reduced transparency, and reduced motion", async () => {
    const user = userEvent.setup();
    const bridge = new MockCoreBridge();
    render(<App bridge={bridge} />);

    await user.click(await screen.findByRole("button", { name: "Open Settings" }));
    const search = screen.getByRole("textbox", { name: "Search settings" });
    await user.type(search, "oled");

    // Searching "oled" automatically switches to Appearance.
    const oledRadio = await screen.findByRole("radio", { name: /Black \(OLED\)/i });
    await user.click(oledRadio);
    expect(document.documentElement.dataset.theme).toBe("black");
    expect(window.localStorage.getItem("homies-theme")).toBe("black");

    await user.clear(search);
    const motionSwitch = screen.getByRole("switch", { name: "Reduce motion" });
    await user.click(motionSwitch);
    expect(document.documentElement.dataset.reduceMotion).toBe("true");
    expect(window.localStorage.getItem("homies-motion-pref")).toBe("reduced");

    const transparencySwitch = screen.getByRole("switch", { name: "Reduce transparency" });
    await user.click(transparencySwitch);
    expect(document.documentElement.dataset.reduceTransparency).toBe("true");
  });

  it("supports guided add, non-persisting test, input preservation on failure, and disabled save without fake connected status", async () => {
    const user = userEvent.setup();
    const bridge = new MockCoreBridge();
    render(<App bridge={bridge} />);

    await user.click(await screen.findByRole("button", { name: "Manage Gateways" }));
    await user.click(screen.getByRole("button", { name: /Add Gateway/i }));

    const urlInput = screen.getByRole("textbox", { name: "Gateway URL" });
    // Embedded credentials in Base URL are rejected without echoing the secret.
    await user.type(urlInput, "https://admin:EmbeddedLeak777@maple.staging.example");
    await user.click(screen.getByRole("button", { name: "Test Connection" }));
    const urlAlert = await screen.findByRole("alert");
    expect(urlAlert.textContent).toContain("embed credentials");
    expect(urlAlert.textContent).not.toContain("EmbeddedLeak777");

    // Valid URL with colliding host prefix ("maple") auto-derives unique ID "maple-2" and label "Maple 2".
    await user.clear(urlInput);
    await user.type(urlInput, "https://maple.staging.example");
    expect(screen.getByText("ID: maple-2")).toBeInTheDocument();

    await user.selectOptions(screen.getByRole("combobox", { name: "Auth mode" }), "password");
    await user.type(screen.getByRole("textbox", { name: "Username" }), "alice");
    const secretInput = screen.getByLabelText("Password or Token");
    await user.type(secretInput, "TopSecretPass444");

    // Non-persisting connection test verifies handshake without saving gateway or secret.
    await user.click(screen.getByRole("button", { name: "Test Connection" }));
    expect(await screen.findByText(/Connection test passed \(not saved\)/i)).toBeInTheDocument();
    expect(bridge.gatewayRuntime.getStoredSecretForTest("maple-2")).toBeUndefined();
    expect((await bridge.getSnapshot()).gateways.some((g) => g.gateway_id === "maple-2")).toBe(
      false,
    );

    // Simulated connection failure on Add & Connect keeps user input intact and never stores secret before connect!
    bridge.gatewayRuntime.setSimulatedError(
      "https://maple.staging.example",
      "HTTP 401 authentication failed for TopSecretPass444",
    );
    await user.click(screen.getByRole("button", { name: "Add & Connect" }));
    const failAlert = await screen.findByRole("alert");
    expect(failAlert.textContent).toContain("401");
    expect(failAlert.textContent).not.toContain("TopSecretPass444");
    expect(urlInput).toHaveValue("https://maple.staging.example");
    expect(secretInput).toHaveValue("TopSecretPass444");
    expect(bridge.gatewayRuntime.getStoredSecretForTest("maple-2")).toBeUndefined();

    // Clear simulated error and add cleanly; secrets must never enter web storage.
    bridge.gatewayRuntime.setSimulatedError("https://maple.staging.example", null);
    await user.click(screen.getByRole("button", { name: "Add & Connect" }));
    expect(await screen.findByRole("article", { name: "Gateway Maple 2" })).toBeInTheDocument();
    expect(JSON.stringify(window.localStorage)).not.toContain("TopSecretPass444");
    expect(JSON.stringify(await bridge.getSnapshot())).not.toContain("TopSecretPass444");

    // Adding a disabled gateway reports saved (not connected) instead of inventing a live state.
    await user.click(screen.getByRole("button", { name: /Add Gateway/i }));
    await user.type(screen.getByRole("textbox", { name: "Gateway URL" }), "http://127.0.0.1:9199");
    await user.click(screen.getByRole("checkbox", { name: "Enable gateway" }));
    await user.click(screen.getByRole("button", { name: "Save Disabled Gateway" }));
    const disabledCard = await screen.findByRole("article", {
      name: "Gateway Local Hermes (9199)",
    });
    expect(within(disabledCard).getByText("DISABLED")).toBeInTheDocument();
  });

  it("redacts deep-link errors, blocks cross-destination credential reuse, separates save vs connect, and keeps disabled endpoints disabled", async () => {
    const user = userEvent.setup();
    const bridge = new MockCoreBridge();
    render(<App bridge={bridge} />);

    await user.click(await screen.findByRole("button", { name: "Manage Gateways" }));

    // 1. Deep-link import redacts invalid URIs and auto-deduplicates colliding host slugs without reusing existing secrets.
    await user.click(screen.getByRole("button", { name: /Import Link/i }));
    const uriInput = screen.getByLabelText("Conduit connect URI");
    await user.type(uriInput, "conduit://connect?password=UriLeakSecret888");
    await user.click(screen.getByRole("button", { name: "Import & Connect" }));
    const importAlert = await screen.findByRole("alert");
    expect(importAlert.textContent).not.toContain("UriLeakSecret888");
    expect(uriInput).toHaveValue("conduit://connect?password=UriLeakSecret888");

    await user.clear(uriInput);
    await user.type(
      uriInput,
      "conduit://connect?url=https%3A%2F%2Fatlas.external.example",
    );
    bridge.gatewayRuntime.handshakeLog.length = 0;
    await user.click(screen.getByRole("button", { name: "Import & Connect" }));
    expect(await screen.findByRole("article", { name: "Gateway Atlas 2" })).toBeInTheDocument();
    expect(bridge.gatewayRuntime.handshakeLog[0]?.hasSecret).toBe(false);

    // 2. Editing an existing endpoint to a changed destination blocks stored credential reuse on Test and Save.
    const mapleCard = screen.getByRole("article", { name: "Gateway maple" });
    await user.click(within(mapleCard).getByRole("button", { name: "Edit maple" }));
    const editUrl = screen.getByRole("textbox", { name: "Gateway URL" });
    await user.clear(editUrl);
    await user.type(editUrl, "https://untrusted.example.com");
    expect(
      screen.getByText(/Stored credentials will never be reused for a new URL/i),
    ).toBeInTheDocument();

    bridge.gatewayRuntime.handshakeLog.length = 0;
    await user.click(screen.getByRole("button", { name: "Test Connection" }));
    expect((await screen.findByRole("alert")).textContent).toMatch(/Destination URL changed/i);
    expect(bridge.gatewayRuntime.handshakeLog).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: "Cancel" }));

    // 3. Disconnect atlas, simulate unreachable server, and edit display name: reports saved + connection failed distinctly.
    const atlasCard = screen.getByRole("article", { name: "Gateway atlas" });
    await user.click(within(atlasCard).getByRole("button", { name: "Disconnect" }));
    bridge.gatewayRuntime.setSimulatedError("atlas", "connection refused");

    await user.click(within(atlasCard).getByRole("button", { name: "Edit atlas" }));
    const nameInput = screen.getByRole("textbox", { name: "Display Name" });
    await user.clear(nameInput);
    await user.type(nameInput, "atlas Studio");
    await user.click(screen.getByRole("button", { name: "Save Changes" }));

    expect(
      await screen.findByText(/Settings saved for 'atlas', but connection failed/i),
    ).toBeInTheDocument();
    const renamedCard = screen.getByRole("article", { name: "Gateway atlas Studio" });
    expect(within(renamedCard).getByText("ATTENTION")).toBeInTheDocument();
    bridge.gatewayRuntime.setSimulatedError("atlas", null);

    // 4. Disable boreal -> stays disabled even after Re-auth; confirmed removal requires Confirm Remove.
    const vpsCard = screen.getByRole("article", { name: "Gateway boreal" });
    await user.click(within(vpsCard).getByRole("switch", { name: "Enable boreal" }));
    expect(within(vpsCard).getByText("DISABLED")).toBeInTheDocument();
    expect(within(vpsCard).getByRole("button", { name: "Connect" })).toBeDisabled();

    await user.click(within(vpsCard).getByRole("button", { name: /Re-auth/i }));
    await user.type(
      within(vpsCard).getByLabelText("New password or token for boreal"),
      "RotatedSecret909",
    );
    await user.click(within(vpsCard).getByRole("button", { name: "Verify & Save" }));
    expect(within(vpsCard).getByText("DISABLED")).toBeInTheDocument();

    // Removal requires explicit confirmation; Escape cancels confirmation without closing Settings.
    await user.click(within(vpsCard).getByRole("button", { name: "Remove boreal" }));
    expect(
      within(vpsCard).getByRole("region", { name: "Confirm removal of boreal" }),
    ).toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("dialog", { name: "Settings" }), { key: "Escape" });
    expect(
      within(vpsCard).queryByRole("region", { name: "Confirm removal of boreal" }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeInTheDocument();

    await user.click(within(vpsCard).getByRole("button", { name: "Remove boreal" }));
    await user.click(within(vpsCard).getByRole("button", { name: "Confirm Remove" }));
    await waitFor(() => {
      expect(screen.queryByRole("article", { name: "Gateway boreal" })).not.toBeInTheDocument();
    });
    expect(bridge.gatewayRuntime.getStoredSecretForTest("boreal")).toBeUndefined();
  });
});
