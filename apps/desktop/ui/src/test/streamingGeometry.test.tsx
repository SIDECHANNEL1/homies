import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ChatTimeline } from "../components/ChatTimeline";
import { StreamingTurnCluster } from "../components/StreamingTurnCluster";
import type { UnifiedConversationSummary } from "../types/core";
import { readStyleSheets } from "./readStyleSheets";

afterEach(cleanup);

function norm(css: string): string {
  return css.replace(/\r\n/g, "\n");
}

function makeWorkingConversation(): UnifiedConversationSummary {
  return {
    id: "dm:atlas:s1",
    kind: "direct",
    title: "Live Turn",
    gateway_id: "atlas",
    gateway_labels: ["atlas"],
    participating_gateway_ids: ["atlas"],
    profile: "default",
    session_id: "s1",
    is_own_fleet: true,
    member_count: 1,
    members: [],
    working: true,
    blocked: false,
    live_status_label: "Thinking",
    unread_count: 0,
    waiting_count: 0,
    is_pinned: false,
    is_archived: false,
    latest_seq: 1,
  };
}

describe("StreamingTurnCluster and 4pt geometry invariants", () => {
  it("renders thinking, tools, and text inside one .msg-turn-cluster.streaming", () => {
    const { container } = render(
      <ChatTimeline
        conversation={makeWorkingConversation()}
        gateways={[]}
        messages={[]}
        hasMoreHistory={false}
        streamingThinking="Reasoning step 1"
        streamingText="Partial reply"
        toolEvents={[
          {
            call_id: "call-1",
            name: "read_file",
            arguments: { path: "README.md" },
            is_error: false,
            completed: false,
          },
        ]}
        waitingItems={[]}
        replyTarget={null}
        onSetReplyTarget={vi.fn()}
        searchOpen={false}
        onOpenSearch={vi.fn()}
        onCloseSearch={vi.fn()}
        inspectorOpen={false}
        onToggleInspector={vi.fn()}
        bannerError={null}
        onDismissError={vi.fn()}
        onDispatch={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    const clusters = container.querySelectorAll(".msg-turn-cluster.streaming");
    expect(clusters).toHaveLength(1);
    const cluster = clusters[0];
    expect(cluster.querySelector('[data-surface="reasoning"]')).toBeInTheDocument();
    expect(cluster.querySelector('[data-surface="tool"]')).toBeInTheDocument();
    expect(cluster.querySelector('[data-surface="streaming-text"]')).toBeInTheDocument();
    expect(screen.getByTestId("thinking-bubbles")).toBeInTheDocument();
  });

  it("renders nothing when StreamingTurnCluster is idle", () => {
    const { container } = render(
      <StreamingTurnCluster
        thinking=""
        thinkingOpen={false}
        onToggleThinking={vi.fn()}
        tools={[]}
        text=""
      />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("enforces shared 4pt geometry tokens, single rule, theme parity, and zero pure white", async () => {
    // Vitest stubs CSS imports (including `?raw`), so the rules are read from disk.
    const sheets = await readStyleSheets();
    const tokens = norm(sheets["tokens.css"] ?? "");
    const surfaces = norm(sheets["surfaces.css"] ?? "");
    const components = norm(sheets["components.css"] ?? "");
    const layout = norm(sheets["layout.css"] ?? "");
    const typing = norm(sheets["typing.css"] ?? "");
    const failureCss = norm(sheets["failure_cards.css"] ?? "");

    expect(tokens).toMatch(/--chat-gutter-x:\s*clamp\(16px,\s*3\.4vw,\s*44px\)/);
    expect(tokens).toMatch(/--surface-pad-x:\s*12px/);
    expect(tokens).toMatch(/--surface-pad-y:\s*8px/);
    expect(tokens).toMatch(/--indicator-gap:\s*var\(--rhythm-2\)/);
    expect(tokens).toMatch(/--indicator-font:\s*12px/);

    expect(components).toMatch(/\.timeline-messages-inner\s*\{[^}]*var\(--chat-gutter-x\)/s);
    expect(surfaces).toMatch(/\.thinking-bubbles-dock\s*\{[^}]*padding:\s*var\(--rhythm-1\)\s+var\(--chat-gutter-x\)\s+var\(--rhythm-2\)/s);
    expect(surfaces).toMatch(/\.event-surface\s*\{[^}]*min-width:\s*min\(100%,\s*240px\)/s);
    expect(surfaces).toMatch(/\.working-glyph\s*\{[^}]*width:\s*12px/s);
    expect(typing).toMatch(/\.typing-sand\s*\{[^}]*width:\s*32px/s);
    expect(layout).toMatch(/@container\s*\(max-width:\s*480px\)[\s\S]*--chat-max-width:\s*92%/);

    const timeRuleMatches = surfaces.match(/\.event-surface-time\s*\{/g) ?? [];
    expect(timeRuleMatches).toHaveLength(1);

    expect(surfaces).toMatch(/:root\[data-theme="black"\]\s+\.thinking-bubbles-dock\s*\{[\s\S]*--tb-core:/);
    expect(surfaces).toMatch(/:root:is\(\[data-theme="glass"\],\s*\[data-render-mode="native"\]\)\s+\.thinking-bubbles-dock\s*\{[\s\S]*--tb-core:/);

    for (const sheet of [tokens, surfaces, components, layout, typing, failureCss]) {
      expect(sheet).not.toMatch(/#fff(?:fff)?\b/i);
      expect(sheet).not.toMatch(/rgba?\(\s*255\s*,\s*255\s*,\s*255\b/i);
    }
  });
});
