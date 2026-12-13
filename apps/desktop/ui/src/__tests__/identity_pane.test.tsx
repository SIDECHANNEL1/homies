import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MockCoreBridge } from "../ipc/mockBridge";
import type { IdentityFileWriteResult } from "../types/core";
import { commandsOf, renderApp } from "../test/renderApp";
import { formatIdentityDate } from "../utils/identityMemory";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  vi.restoreAllMocks();
});

async function openDirectIdentityTab(
  bridge: MockCoreBridge = new MockCoreBridge(),
  chatTitle = "atlas Workspace",
) {
  await renderApp(bridge);
  const sidebar = screen.getByRole("complementary", { name: "Conversations" });
  fireEvent.click(within(sidebar).getByText(chatTitle));

  const inspector = screen.getByRole("complementary", { name: "Conversation Inspector" });
  const identityTab = within(inspector).getByRole("tab", { name: "Identity" });
  fireEvent.click(identityTab);
  await within(inspector).findByTestId("identity-pane");
  return { bridge, inspector };
}

describe("Identity memory parser and date formatting", () => {
  it("omits dates when absent or unparseable instead of fabricating values", () => {
    expect(formatIdentityDate(null)).toBeNull();
    expect(formatIdentityDate(undefined)).toBeNull();
    expect(formatIdentityDate("")).toBeNull();
    expect(formatIdentityDate("not-a-date")).toBeNull();
    expect(formatIdentityDate("2026-10-12T08:00:00Z")).toBe("12.10.26");
  });
});

describe("Muse-style Identity tab", () => {
  it("renders four file cards with real availability states and omits fabricated dates", async () => {
    const bridge = new MockCoreBridge();
    const { inspector } = await openDirectIdentityTab(bridge);

    expect(within(inspector).getByRole("heading", { name: "Identity" })).toBeInTheDocument();
    expect(within(inspector).getByTestId("identity-status")).toHaveTextContent("Waiting");

    const soulCard = within(inspector).getByTestId("identity-card-SOUL.md");
    const identityCard = within(inspector).getByTestId("identity-card-IDENTITY.md");
    const memoryCard = within(inspector).getByTestId("identity-card-MEMORY.md");
    const userCard = within(inspector).getByTestId("identity-card-USER.md");

    await waitFor(() => {
      expect(soulCard).not.toBeDisabled();
      expect(soulCard).toHaveTextContent("ACCESS WITH CARE");
      expect(memoryCard).not.toBeDisabled();
      expect(memoryCard).toHaveTextContent("READ-ONLY SNAPSHOT");
      expect(userCard).not.toBeDisabled();
      expect(userCard).toHaveTextContent("READ-ONLY SNAPSHOT");
      expect(identityCard).toBeDisabled();
      expect(identityCard).toHaveTextContent("Not available on this gateway");
    });

    // No server-supplied file-specific date was set, so dates must be omitted.
    expect(within(inspector).queryByTestId("identity-date-SOUL.md")).toBeNull();
    expect(within(inspector).queryByTestId("identity-date-MEMORY.md")).toBeNull();

    // Opening MEMORY.md shows the parsed builtin block read-only without external preamble.
    fireEvent.click(memoryCard);
    const viewer = await within(inspector).findByRole("region", { name: "MEMORY.md editor" });
    expect(within(viewer).getByText("Read-only")).toBeInTheDocument();
    const snapshotArea = within(viewer).getByLabelText("MEMORY.md snapshot") as HTMLTextAreaElement;
    expect(snapshotArea.value).toContain("Homies desktop runs on Tauri v2 + React 19.");
    expect(snapshotArea.value).not.toContain("Honcho");
    expect(within(viewer).queryByRole("button", { name: "Save" })).toBeNull();

    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => {
      expect(within(inspector).queryByRole("region", { name: "MEMORY.md editor" })).toBeNull();
    });
    expect(document.activeElement).toBe(memoryCard);
  });

  it("shows MEMORY.md and USER.md unavailable when a gateway lacks /memory/context and supports /personality fallback", async () => {
    const bridge = new MockCoreBridge();
    const readFile = bridge.readIdentityFile.bind(bridge);
    vi.spyOn(bridge, "readIdentityFile").mockImplementation((gateway, profile, file) =>
      file === "SOUL.md" ? Promise.resolve({ available: true, writable: false, content: "Fallback personality snapshot." }) : readFile(gateway, profile, file),
    );

    const { inspector } = await openDirectIdentityTab(bridge, "VPS Honcho Check");
    const soulCard = within(inspector).getByTestId("identity-card-SOUL.md");
    const memoryCard = within(inspector).getByTestId("identity-card-MEMORY.md");
    const userCard = within(inspector).getByTestId("identity-card-USER.md");

    await waitFor(() => {
      expect(soulCard).not.toBeDisabled();
      expect(soulCard).toHaveTextContent("READ-ONLY SNAPSHOT");
      expect(memoryCard).toBeDisabled();
      expect(memoryCard).toHaveTextContent("Not available on this gateway");
      expect(userCard).toBeDisabled();
      expect(userCard).toHaveTextContent("Not available on this gateway");
    });

    fireEvent.click(soulCard);
    const viewer = await within(inspector).findByRole("region", { name: "SOUL.md editor" });
    expect(within(viewer).getByText("Read-only")).toBeInTheDocument();
    expect(
      (within(viewer).getByLabelText("SOUL.md snapshot") as HTMLTextAreaElement).value,
    ).toBe("Fallback personality snapshot.");
  });

  it("enforces save idempotency: unchanged save does zero writes, dirty save does one, second identical save is a no-op", async () => {
    const bridge = new MockCoreBridge();
    const writeFile = bridge.writeIdentityFile.bind(bridge);
    const writes = vi.spyOn(bridge, "writeIdentityFile").mockImplementation(async (...args) => ({
      ...await writeFile(...args), updated_at: "2026-10-12T12:00:00Z",
    }));
    const { inspector } = await openDirectIdentityTab(bridge);

    const soulCard = within(inspector).getByTestId("identity-card-SOUL.md");
    await waitFor(() => expect(soulCard).not.toBeDisabled());
    expect(within(inspector).queryByTestId("identity-date-SOUL.md")).toBeNull();

    // 1. Saving unchanged content performs zero writes and closes cleanly.
    fireEvent.click(soulCard);
    const editor1 = await within(inspector).findByRole("region", { name: "SOUL.md editor" });
    fireEvent.click(within(editor1).getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(within(inspector).queryByRole("region", { name: "SOUL.md editor" })).toBeNull();
    });
    expect(writes.mock.calls).toHaveLength(0);
    expect(document.activeElement).toBe(soulCard);

    // 2. Dirty save performs exactly one write and updates the revision date from the response.
    fireEvent.click(soulCard);
    const editor2 = await within(inspector).findByRole("region", { name: "SOUL.md editor" });
    const textarea = within(editor2).getByLabelText("SOUL.md markdown editor") as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Updated SOUL instructions." } });
    fireEvent.click(within(editor2).getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(within(editor2).getByText("Saved")).toBeInTheDocument();
    });
    expect(writes.mock.calls).toHaveLength(1);
    expect(writes).toHaveBeenCalledWith("atlas", "default", "SOUL.md", "Updated SOUL instructions.");

    // 3. A second identical save issues zero writes and closes cleanly.
    fireEvent.click(within(editor2).getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(within(inspector).queryByRole("region", { name: "SOUL.md editor" })).toBeNull();
    });
    expect(writes.mock.calls).toHaveLength(1);
    expect(within(inspector).getByTestId("identity-date-SOUL.md")).toHaveTextContent("12.10.26");
  });

  it("collapses rapid in-flight saves to one write and does not report mid-flight diverged draft as saved", async () => {
    const bridge = new MockCoreBridge();
    let resolveFirst: ((res: IdentityFileWriteResult) => void) | null = null;
    const writes = vi.spyOn(bridge, "writeIdentityFile").mockImplementationOnce(() =>
      new Promise<IdentityFileWriteResult>(resolve => { resolveFirst = resolve; }),
    );

    const { inspector } = await openDirectIdentityTab(bridge);
    const soulCard = within(inspector).getByTestId("identity-card-SOUL.md");
    await waitFor(() => expect(soulCard).not.toBeDisabled());
    expect(within(inspector).queryByTestId("identity-date-SOUL.md")).toBeNull();

    fireEvent.click(soulCard);
    const editor = await within(inspector).findByRole("region", { name: "SOUL.md editor" });
    const textarea = within(editor).getByLabelText("SOUL.md markdown editor") as HTMLTextAreaElement;

    fireEvent.change(textarea, { target: { value: "First in-flight draft" } });

    // Trigger two rapid saves (click + Cmd+S) while the first write is still in flight.
    fireEvent.click(within(editor).getByRole("button", { name: "Save" }));
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "s", metaKey: true });
    expect(writes).toHaveBeenCalledTimes(1);

    // Mutate the draft while the first write is still pending.
    fireEvent.change(textarea, { target: { value: "Second draft edited mid-flight" } });

    await act(async () => {
      resolveFirst?.({ ok: true, content: "First in-flight draft", updated_at: null });
    });

    // Must NOT be reported as saved because the draft changed mid-flight.
    await waitFor(() => {
      expect(within(editor).getByText("Unsaved")).toBeInTheDocument();
    });
    expect(within(editor).queryByText("Saved")).toBeNull();
    expect(within(editor).getByText("Edited while saving")).toBeInTheDocument();

    // Dirty guard blocks Escape while unsaved changes remain.
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    expect(within(editor).getByText("Discard unsaved changes?")).toBeInTheDocument();
    expect(within(inspector).getByRole("region", { name: "SOUL.md editor" })).toBeInTheDocument();
  });

  it("keeps a failed save editable and retries the current draft", async () => {
    const bridge = new MockCoreBridge();
    const writes = vi.spyOn(bridge, "writeIdentityFile").mockResolvedValueOnce({ ok: false, content: "" });
    const { inspector } = await openDirectIdentityTab(bridge);
    const card = within(inspector).getByTestId("identity-card-SOUL.md");
    await waitFor(() => expect(card).toBeEnabled());
    fireEvent.click(card);
    const editor = within(inspector).getByRole("region", { name: "SOUL.md editor" });
    const textarea = within(editor).getByRole("textbox");
    fireEvent.change(textarea, { target: { value: "Retain this draft" } });
    fireEvent.keyDown(textarea, { key: "s", metaKey: true });
    expect(await within(editor).findByRole("alert")).toHaveTextContent("did not confirm");
    expect(textarea).toHaveValue("Retain this draft");
    fireEvent.click(within(editor).getByRole("button", { name: "Save" }));
    expect(await within(editor).findByText("Saved")).toBeInTheDocument();
    expect(writes).toHaveBeenCalledTimes(2);
  });

  it("opens full-panel Profile description editor from Edit (never mislabeled IDENTITY.md) and restores focus on Escape", async () => {
    const bridge = new MockCoreBridge();
    const { inspector } = await openDirectIdentityTab(bridge);

    const editBtn = within(inspector).getByRole("button", { name: "Edit" });
    fireEvent.click(editBtn);

    const editor = await within(inspector).findByRole("region", {
      name: "Profile description editor",
    });
    expect(within(editor).getByText("Profile description")).toBeInTheDocument();
    expect(within(editor).queryByText("IDENTITY.md")).toBeNull();

    // Toolbar supports H2, Bold, Italic.
    expect(within(editor).getByRole("button", { name: "Heading 2" })).toBeInTheDocument();
    expect(within(editor).getByRole("button", { name: "Bold" })).toBeInTheDocument();
    expect(within(editor).getByRole("button", { name: "Italic" })).toBeInTheDocument();

    const textarea = within(editor).getByLabelText(
      "Profile description markdown editor",
    ) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Updated coordinator description" } });
    fireEvent.click(within(editor).getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(within(editor).getByText("Saved")).toBeInTheDocument();
    });
    const personaCmds = commandsOf(bridge, "update_profile_persona");
    expect(personaCmds).toHaveLength(1);
    expect(personaCmds[0]).toMatchObject({
      gateway_id: "atlas",
      profile: "default",
      description: "Updated coordinator description",
    });

    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => {
      expect(
        within(inspector).queryByRole("region", { name: "Profile description editor" }),
      ).toBeNull();
    });
    expect(document.activeElement).toBe(editBtn);
  });

  it("opens and keyboard-dismisses the avatar lightbox with focus restoration and handles Remove", async () => {
    const bridge = new MockCoreBridge();
    const { inspector } = await openDirectIdentityTab(bridge);

    const optionsBtn = within(inspector).getByRole("button", { name: "Avatar options" });
    fireEvent.click(optionsBtn);
    const expandItem = within(inspector).getByRole("menuitem", { name: "Expand" });
    fireEvent.click(expandItem);

    const lightbox = await screen.findByRole("dialog", { name: "atlas Main avatar preview" });
    const closeBtn = within(lightbox).getByRole("button", { name: "Close avatar preview" });
    expect(document.activeElement).toBe(closeBtn);

    // Tab stays trapped inside the lightbox.
    fireEvent.keyDown(window, { key: "Tab" });
    expect(document.activeElement).toBe(closeBtn);

    // Escape dismisses the lightbox and restores focus.
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "atlas Main avatar preview" })).toBeNull();
    });
    expect(document.activeElement).toBe(optionsBtn);

    // Remove dispatches profiles.set_asset clear via update_profile_persona.
    fireEvent.click(optionsBtn);
    fireEvent.click(within(inspector).getByRole("menuitem", { name: "Remove" }));
    await waitFor(() => {
      const cmds = commandsOf(bridge, "update_profile_persona");
      expect(cmds).toContainEqual({
        command: "update_profile_persona",
        gateway_id: "atlas",
        profile: "default",
        avatar_data_url: null,
        clear_avatar: true,
      });
    });
  });

  it("shows no Identity tab on groups and falls back cleanly to Group Info", async () => {
    const bridge = new MockCoreBridge();
    const { inspector } = await openDirectIdentityTab(bridge);
    expect(within(inspector).getByRole("heading", { name: "Identity" })).toBeInTheDocument();

    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("Ops Council"));

    await waitFor(() => {
      expect(within(inspector).getByRole("heading", { name: "Group Info" })).toBeInTheDocument();
    });
    expect(within(inspector).queryByRole("tab", { name: "Identity" })).toBeNull();
    expect(within(inspector).getByRole("tab", { name: "Overview" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(within(inspector).getByRole("tab", { name: /Activity/ })).toBeInTheDocument();
  });
});
