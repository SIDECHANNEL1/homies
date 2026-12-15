import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ApprovalSheet } from "../components/ApprovalSheet";
import type { WaitingItemView } from "../types/core";

const item: WaitingItemView = {
  id: "direct:gw:req-1",
  kind: "approval",
  gateway_id: "gw",
  gateway_label: "atlas",
  conversation_id: "dm:atlas:s1",
  room_id: null,
  session_id: "s1",
  agent_label: "Willow",
  title: "Approval in Release prep",
  detail: "Run the migration?",
  command: "pnpm migrate",
  options: ["once", "deny"],
  metadata: { command_sha: "a".repeat(64) },
};

describe("ApprovalSheet", () => {
  it("sends one answer even when the card is clicked twice before it settles", async () => {
    let settle: () => void = () => {};
    const respond = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          settle = resolve;
        }),
    );
    render(<ApprovalSheet item={item} onDispatch={respond} onRespond={respond} />);

    const approve = screen.getByRole("button", { name: "once" });
    fireEvent.click(approve);
    fireEvent.click(approve);

    expect(respond).toHaveBeenCalledTimes(1);
    expect(respond).toHaveBeenCalledWith({
      command: "respond_waiting",
      item_id: item.id,
      choice: "once",
    });

    await act(async () => {
      settle();
    });
    expect(await screen.findByText(/Answered/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "once" })).toBeDisabled();
  });

  it("shows why an answer did not go and lets the user retry", async () => {
    const respond = vi
      .fn()
      .mockRejectedValueOnce(
        new Error("Hermes is waiting on a different command in this chat now."),
      )
      .mockResolvedValueOnce(undefined);
    render(<ApprovalSheet item={item} onDispatch={respond} onRespond={respond} />);

    fireEvent.click(screen.getByRole("button", { name: "deny" }));

    expect(
      await screen.findByText(/waiting on a different command/),
    ).toBeInTheDocument();
    const deny = screen.getByRole("button", { name: "deny" });
    expect(deny).not.toBeDisabled();

    fireEvent.click(deny);
    expect(respond).toHaveBeenCalledTimes(2);
  });
});
