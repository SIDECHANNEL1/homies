import { cleanup, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { MockCoreBridge } from "../ipc/mockBridge";
import { renderApp } from "../test/renderApp";
import { readStyleSheets } from "../test/readStyleSheets";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

describe("Floating chrome and chat rhythm invariants", () => {
  it("renders every view header inside its own floating chrome layer", async () => {
    await renderApp(new MockCoreBridge());
    await screen.findByTestId("timeline-header");

    const header = screen.getByTestId("timeline-header");
    const chrome = header.closest(".timeline-chrome");
    expect(chrome, "timeline header must live inside .timeline-chrome").not.toBeNull();

    // The scroll area is a sibling of the chrome, not a descendant: the header
    // overlays it instead of occupying a strip above it.
    const stack = chrome!.parentElement!;
    expect(stack.className).toContain("timeline-stage");
    const scroller = stack.querySelector(".timeline-messages");
    expect(scroller).not.toBeNull();
    expect(chrome!.contains(scroller!)).toBe(false);

    const sidebarHeader = document.querySelector(".pane-sidebar .pane-chrome .pane-header");
    expect(sidebarHeader, "sidebar header must be wrapped in .pane-chrome").not.toBeNull();
  });

  it("keeps the header translucent with a graduated blur instead of a solid band", async () => {
    const styles = await readStyleSheets();
    const layout = styles["layout.css"] ?? "";
    const components = styles["components.css"] ?? "";

    const headerRule = layout.match(/\.pane-header,\n\.timeline-header \{([\s\S]*?)\n\}/)?.[1] ?? "";
    expect(headerRule).toContain("background: transparent");
    expect(headerRule).not.toMatch(/border-bottom:\s*1px/);

    const chromeRule = layout.match(/\.pane-chrome,\n\.timeline-chrome \{([\s\S]*?)\n\}/)?.[1] ?? "";
    expect(chromeRule).toContain("position: absolute");

    const blurRule = layout.match(/\.pane-chrome::before,[\s\S]*?\{([\s\S]*?)\n\}/)?.[1] ?? "";
    expect(blurRule).toContain("backdrop-filter");
    expect(blurRule).toContain("mask-image");
    expect(blurRule).toContain("linear-gradient");
    expect(blurRule).toContain("background: var(--glass-tint)");
    expect(blurRule).toContain("backdrop-filter: var(--glass-blur)");
    expect(blurRule).toContain("box-shadow: inset 0 -1px 0 var(--glass-hairline)");
    expect(blurRule).toMatch(/mask-image:\s*linear-gradient\([\s\S]*?#000 100%\s*\)/);
    expect(blurRule).not.toMatch(/mask-image:[\s\S]*?transparent 100%/);

    // Content reserves the measured chrome height rather than a hardcoded strip.
    expect(components).toContain("var(--timeline-chrome-height");
    expect(styles["sidebar.css"] ?? "").toContain("var(--pane-chrome-height");
    expect(styles["panels.css"] ?? "").toContain("var(--pane-chrome-height");
  });

  it("re-enables the unified glass blur in native chrome with grayscale tokens and reduced-transparency fallbacks", async () => {
    const styles = await readStyleSheets();
    const layout = styles["layout.css"] ?? "";
    const tokens = styles["tokens.css"] ?? "";

    const nativeScrimMatch = layout.match(
      /:root\[data-render-mode="native"\] \.pane-chrome::before,\n:root\[data-render-mode="native"\] \.timeline-chrome::before \{([\s\S]*?)\n\}/,
    );
    expect(nativeScrimMatch, "native chrome scrim rule must exist in layout.css").not.toBeNull();
    const nativeScrim = nativeScrimMatch?.[1] ?? "";
    expect(nativeScrim).not.toMatch(/backdrop-filter:\s*none/);
    expect(nativeScrim).not.toMatch(/mask-image:\s*none/);

    expect(nativeScrim).toContain("-webkit-backdrop-filter: var(--glass-blur) !important");
    expect(nativeScrim).toContain("backdrop-filter: var(--glass-blur) !important");
    expect(tokens).toContain("--glass-blur: blur(22px) saturate(1.12)");
    expect(tokens).toContain("--glass-tint: rgba(55, 55, 55, 0.36)");
    expect(tokens).toContain("--glass-hairline: rgba(240, 240, 240, 0.18)");

    // Native chrome scrim inherits the mask gradient and 1px bottom hairline from the base scrim.
    const baseScrim =
      layout.match(/\.pane-chrome::before,\n\.timeline-chrome::before \{([\s\S]*?)\n\}/)?.[1] ?? "";
    expect(baseScrim).toMatch(/mask-image:\s*linear-gradient\(/);
    expect(baseScrim).toContain("box-shadow: inset 0 -1px 0 var(--glass-hairline)");

    // Every chrome scrim, soft, and hairline RGBA token must be strictly neutral grayscale (R === G === B).
    const chromeRgbaMatches = [
      ...tokens.matchAll(
        /--chrome-(?:scrim|scrim-soft|border):\s*rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,/g,
      ),
    ];
    expect(chromeRgbaMatches.length).toBeGreaterThanOrEqual(15);
    for (const match of chromeRgbaMatches) {
      const r = Number(match[1]);
      const g = Number(match[2]);
      const b = Number(match[3]);
      expect(r, `non-grayscale chrome token: ${match[0]}`).toBe(g);
      expect(g, `non-grayscale chrome token: ${match[0]}`).toBe(b);
      expect(r).toBeLessThan(255);
    }

    // Reduced-transparency opaque --chrome-solid fallback must remain active across standard and native modes.
    expect(tokens).toMatch(/--chrome-solid:\s*#[0-9a-f]{6}/i);
    const reducedMedia =
      layout.match(/@media \(prefers-reduced-transparency: reduce\) \{([\s\S]*?)\n\}/)?.[1] ?? "";
    expect(reducedMedia).toContain(':root[data-render-mode="native"] .pane-chrome::before');
    expect(reducedMedia).toContain(':root[data-render-mode="native"] .timeline-chrome::before');
    expect(reducedMedia).toContain("background: var(--chrome-solid)");
    expect(reducedMedia).toContain("-webkit-backdrop-filter: none !important");
    expect(reducedMedia).toContain("backdrop-filter: none !important");
    expect(reducedMedia).toContain("mask-image: none");

    const reducedAttr =
      layout.match(
        /:root\[data-reduce-transparency="true"\] \.pane-chrome::before,\n:root\[data-reduce-transparency="true"\] \.timeline-chrome::before \{([\s\S]*?)\n\}/,
      )?.[1] ?? "";
    expect(reducedAttr).toContain("background: var(--chrome-solid)");
    expect(reducedAttr).toContain("-webkit-backdrop-filter: none !important");
    expect(reducedAttr).toContain("backdrop-filter: none !important");
  });

  it("uses one 4pt rhythm scale for chat surfaces", async () => {
    const styles = await readStyleSheets();
    const tokens = styles["tokens.css"] ?? "";
    const surfaces = styles["surfaces.css"] ?? "";
    const messages = styles["messages.css"] ?? "";

    for (const token of [
      "--rhythm-1: 4px",
      "--rhythm-2: 8px",
      "--rhythm-3: 12px",
      "--rhythm-4: 16px",
      "--chat-turn-gap",
      "--chat-cluster-gap",
      "--chat-burst-gap",
      "--chat-bubble-pad-y",
      "--chat-max-width",
    ]) {
      expect(tokens, `missing rhythm token ${token}`).toContain(token);
    }

    expect(surfaces).toContain("gap: var(--chat-cluster-gap)");
    expect(messages).toContain("var(--chat-burst-gap)");
  });
});
