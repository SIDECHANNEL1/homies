import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MockCoreBridge } from "../ipc/mockBridge";
import { renderApp } from "../test/renderApp";
import { readStyleSheets } from "../test/readStyleSheets";

async function readAllCssFiles(): Promise<{ name: string; content: string }[]> {
  const sheets = await readStyleSheets();
  return Object.entries(sheets)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([name, content]) => ({ name, content }));
}

class MacGlassMockBridge extends MockCoreBridge {
  public readonly appearanceCalls: string[] = [];

  async getPlatformCapabilities() {
    return { os: "macos", supports_liquid_glass: true, native_mode_default: true };
  }

  async setWindowAppearance(theme: "light" | "dark" | "black" | "glass") {
    this.appearanceCalls.push(theme);
  }
}

class StandardPlatformMockBridge extends MockCoreBridge {
  async getPlatformCapabilities() {
    return { os: "linux", supports_liquid_glass: false, native_mode_default: false };
  }
}

afterEach(() => {
  cleanup();
  delete document.documentElement.dataset.platform;
  delete document.documentElement.dataset.theme;
  delete document.documentElement.dataset.renderMode;
  delete document.documentElement.dataset.macosOverlay;
  window.localStorage.clear();
  vi.restoreAllMocks();
});

describe("Liquid Glass & Zero-Fill Invariants", () => {
  it("contains zero pure white fills across all stylesheets", async () => {
    const files = await readAllCssFiles();
    expect(files.length).toBeGreaterThanOrEqual(10);
    const pureWhiteRegex = /#fff\b|#ffffff\b|rgba?\(\s*255\s*,\s*255\s*,\s*255\b/i;
    for (const file of files) {
      expect(file.content.length, `${file.name} should be non-empty`).toBeGreaterThan(20);
      expect(file.content, `pure white fill found in ${file.name}`).not.toMatch(pureWhiteRegex);
    }
  });

  it("reads the Windows platform once across theme changes and keeps standard rendering", async () => {
    const bridge = new StandardPlatformMockBridge();
    const capabilities = vi.spyOn(bridge, "getPlatformCapabilities").mockResolvedValue({
      os: "windows", supports_liquid_glass: false, native_mode_default: false,
    });
    await renderApp(bridge);
    await waitFor(() => expect(document.documentElement.dataset.platform).toBe("windows"));
    fireEvent.click(screen.getByLabelText(/^Theme: /));
    expect(capabilities).toHaveBeenCalledTimes(1);
    expect(document.documentElement.dataset.renderMode).toBe("standard");
    expect(screen.queryByLabelText("Toggle Liquid Glass Theme")).toBeNull();
  });

  it("gives Windows islands a neutral translucent fill and respects transparency preferences", async () => {
    const files = await readAllCssFiles();
    const css = files.find((file) => file.name === "tokens_windows.css")?.content ?? "";
    const [material, fallback] = css.split("@media (prefers-reduced-transparency: reduce), (forced-colors: active)");
    expect(material).toContain(':root[data-platform="windows"][data-render-mode="standard"]');
    expect(material).toContain("--windows-backdrop: blur(24px) saturate(1.25)");
    for (const token of ["--bg-rail", "--bg-sidebar", "--bg-stage", "--bg-composer-island", "--bg-popover"]) {
      const fill = material.split(`${token}: `)[1]?.split(";")[0] ?? "";
      const colors = [...fill.matchAll(/rgba\((\d+), (\d+), (\d+), ([\d.]+)\)/g)];
      expect(colors).toHaveLength(2);
      for (const [, red, green, blue, alpha] of colors) {
        expect([green, blue]).toEqual([red, red]);
        expect(Number(alpha)).toBeGreaterThan(0);
        expect(Number(alpha)).toBeLessThan(1);
      }
      expect(fallback).toContain(`${token}: var(--chrome-solid)`);
    }
    expect(fallback).toContain("--windows-backdrop: none");
    expect(fallback).toContain("mask-image: none");
  });

  it("uses a single uncolored glass theme block without per-theme native duplicates", async () => {
    const files = await readAllCssFiles();
    const tokens = files.find((f) => f.name === "tokens.css")?.content ?? "";

    expect(tokens).not.toMatch(/:root\[data-theme="light"\]\[data-render-mode="native"\]/);
    expect(tokens).not.toMatch(/:root\[data-theme="dark"\]\[data-render-mode="native"\]/);
    expect(tokens).not.toMatch(/:root\[data-theme="black"\]\[data-render-mode="native"\]/);

    const glassBlockMatch = tokens.match(
      /:root\[data-theme="glass"\],\s*:root\[data-render-mode="native"\]\s*\{([\s\S]*?)\}/,
    );
    expect(glassBlockMatch, "single unified glass/native token block missing").not.toBeNull();
    const block = glassBlockMatch?.[1] ?? "";
    for (const tokenName of [
      "--bg-window",
      "--window-bed",
      "--bg-rail",
      "--bg-sidebar",
      "--bg-stage",
      "--bg-canvas",
      "--bg-chrome",
      "--bg-console",
      "--bg-selected",
      "--bg-active-row",
      "--bg-bubble-in",
      "--bg-bubble-out",
      "--bg-modal",
      "--bg-popover",
      "--cta-bg",
      "--avatar-0",
    ]) {
      expect(block).toMatch(new RegExp(`${tokenName}:\\s*transparent;`));
    }

    expect(tokens).toMatch(
      /:root\[data-render-mode="native"\][\s\S]*backdrop-filter:\s*none\s*!important;/,
    );
  });

  it("cycles light -> dark -> black -> glass -> light on macOS and falls back on non-glass platforms", async () => {
    window.localStorage.setItem("homies-theme", "light");
    const macBridge = new MacGlassMockBridge();
    await renderApp(macBridge);

    await screen.findByLabelText("Toggle Liquid Glass Theme");
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(document.documentElement.dataset.renderMode).toBe("standard");

    const cycleBtn = () => screen.getByLabelText(/^Theme: /);
    fireEvent.click(cycleBtn());
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(document.documentElement.dataset.renderMode).toBe("standard");

    fireEvent.click(cycleBtn());
    expect(document.documentElement.dataset.theme).toBe("black");
    expect(document.documentElement.dataset.renderMode).toBe("standard");

    fireEvent.click(cycleBtn());
    await waitFor(() => {
      expect(document.documentElement.dataset.theme).toBe("glass");
      expect(document.documentElement.dataset.renderMode).toBe("native");
    });
    expect(macBridge.appearanceCalls).toContain("glass");

    fireEvent.click(cycleBtn());
    await waitFor(() => {
      expect(document.documentElement.dataset.theme).toBe("light");
      expect(document.documentElement.dataset.renderMode).toBe("standard");
    });

    cleanup();
    delete document.documentElement.dataset.theme;
    delete document.documentElement.dataset.renderMode;
    window.localStorage.setItem("homies-theme", "glass");
    const stdBridge = new StandardPlatformMockBridge();
    await renderApp(stdBridge);

    await waitFor(() => {
      expect(document.documentElement.dataset.theme).toBe("glass");
      expect(document.documentElement.dataset.renderMode).toBe("standard");
    });
    expect(screen.queryByLabelText("Toggle Liquid Glass Theme")).toBeNull();
    fireEvent.click(screen.getByLabelText(/^Theme: /));
    expect(document.documentElement.dataset.theme).toBe("light");
  });

  it("uses zero background color on selected chat rows, rail tabs, and composer selections", async () => {
    const files = await readAllCssFiles();
    const cssAll = files.map((f) => f.content).join("\n");
    for (const selector of [
      ".chat-row.active",
      ".rail-tab-btn.active",
      ".rail-gw-btn.active",
      ".rail-icon-btn.active",
      ".composer-popover-item.selected",
      ".effort-step.active",
    ]) {
      const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      const match = cssAll.match(new RegExp(`${escaped}\\s*\\{([\\s\\S]*?)\\}`));
      expect(match, `missing CSS rule for ${selector}`).not.toBeNull();
      expect(match?.[1] ?? "", `${selector} must use a transparent or achromatic overlay fill`).toMatch(
        /background:\s*(transparent|var\(--overlay-hover\));/,
      );
    }
  });

  it("keeps glass hairlines on top/bottom edges only and active insets opaque without touching other themes", async () => {
    const files = await readAllCssFiles();
    const css = Object.fromEntries(files.map((f) => [f.name, f.content]));

    expect(css["tokens.css"]).toContain("--glass-inset: rgba(0, 0, 0, 0.6);");

    const layoutGlassRule = css["layout.css"].match(
      /:root\[data-theme="glass"\] \.window-controls-island,\n:root\[data-theme="glass"\] \.pane-rail,\n:root\[data-theme="glass"\] \.pane-sidebar,\n:root\[data-theme="glass"\] \.timeline-stage,\n:root\[data-theme="glass"\] \.pane-console \{([\s\S]*?)\n\}/,
    )?.[1] ?? "";
    expect(layoutGlassRule).toContain("border-top: 1px solid var(--glass-hairline);");
    expect(layoutGlassRule).toContain("border-bottom: 1px solid var(--glass-hairline);");
    expect(layoutGlassRule).toContain("border-left: none;");
    expect(layoutGlassRule).toContain("border-right: none;");

    const panelsGlassRule = css["panels.css"].match(
      /:root\[data-theme="glass"\] \.composer-island \{([\s\S]*?)\n\}/,
    )?.[1] ?? "";
    expect(panelsGlassRule).toContain("border-top: 1px solid var(--glass-hairline);");
    expect(panelsGlassRule).toContain("border-bottom: 1px solid var(--glass-hairline);");
    expect(panelsGlassRule).toContain("border-left: none;");
    expect(panelsGlassRule).toContain("border-right: none;");

    // Unscoped base rules still carry the full perimeter border for dark/light/black themes.
    expect(css["layout.css"]).toMatch(/\.pane-rail,\n\.pane-sidebar,\n\.timeline-stage,\n\.pane-console \{[^}]*border: 1px solid var\(--island-border\);/);
    expect(css["panels.css"]).toMatch(/\.composer-island \{[^}]*border: 1px solid var\(--island-border\);/);
    expect(css["layout.css"]).toMatch(/\.window-controls-island \{[^}]*border: 1px solid var\(--island-border\);/);

    const sidebarGlassRule = css["sidebar.css"].match(
      /:root\[data-theme="glass"\] \.chat-row\.active \{([\s\S]*?)\n\}/,
    );
    expect(sidebarGlassRule, "sidebar.css missing glass inset rule").not.toBeNull();

    const railGlassRule = css["rail.css"].match(
      /:root\[data-theme="glass"\] \.rail-tab-btn\.active,\n:root\[data-theme="glass"\] \.rail-gw-btn\.active,\n:root\[data-theme="glass"\] \.rail-icon-btn\.active \{([\s\S]*?)\n\}/,
    );
    expect(railGlassRule, "rail.css missing glass inset rule").not.toBeNull();

    for (const rule of [sidebarGlassRule?.[1] ?? "", railGlassRule?.[1] ?? ""]) {
      expect(rule).toContain("background: var(--glass-inset);");
      expect(rule).toContain("border-color: transparent;");
      expect(rule).toContain("box-shadow: none;");
    }
  });

  it("defines a light glass appearance whose composited luminance matches the measured iOS light tab bar", async () => {
    const files = await readAllCssFiles();
    const tokens = files.find((f) => f.name === "tokens.css")?.content ?? "";

    const lightBlock = tokens.match(
      /:root\[data-theme="glass"\]\[data-appearance="light"\] \{([\s\S]*?)\n\}/,
    )?.[1] ?? "";
    expect(lightBlock, "light glass appearance block missing").not.toBe("");
    expect(lightBlock).toContain("color-scheme: light;");

    const parseRgba = (block: string, token: string) => {
      const m = block.match(new RegExp(`${token}:\\s*rgba\\((\\d+),\\s*(\\d+),\\s*(\\d+),\\s*([\\d.]+)\\)`));
      expect(m, `${token} missing or not rgba()`).not.toBeNull();
      return { r: Number(m?.[1]), g: Number(m?.[2]), b: Number(m?.[3]), a: Number(m?.[4]) };
    };
    const composite = (fg: { r: number; g: number; b: number; a: number }, bg: number) =>
      fg.r * fg.a + bg * (1 - fg.a);

    // Telegram light sample, white background: bar 248/255, pill 228-235 (0.88-0.97 of the bar).
    const lightTint = parseRgba(lightBlock, "--glass-tint");
    const lightBar = composite(lightTint, 255);
    expect(lightBar).toBeGreaterThanOrEqual(235);
    expect(lightBar).toBeLessThanOrEqual(252);
    const lightInset = parseRgba(lightBlock, "--glass-inset");
    const lightPill = composite(lightInset, lightBar);
    expect(lightPill / lightBar).toBeGreaterThanOrEqual(0.88);
    expect(lightPill / lightBar).toBeLessThanOrEqual(0.97);
    const lightHairline = parseRgba(lightBlock, "--glass-hairline");
    expect(lightHairline.r).toBe(lightHairline.b);

    // Dark glass stays the measured dark material: bar ~20/255 on black, pill 0.25-0.65 of the bar.
    const darkBlock = tokens.match(
      /:root\[data-theme="glass"\],\s*:root\[data-render-mode="native"\] \{([\s\S]*?)\n\}/,
    )?.[1] ?? "";
    const darkTint = parseRgba(darkBlock, "--glass-tint");
    const darkBar = composite(darkTint, 0);
    expect(darkBar).toBeGreaterThanOrEqual(15);
    expect(darkBar).toBeLessThanOrEqual(40);
    const darkInset = parseRgba(darkBlock, "--glass-inset");
    const darkPill = composite(darkInset, darkBar);
    expect(darkPill / darkBar).toBeGreaterThanOrEqual(0.25);
    expect(darkPill / darkBar).toBeLessThanOrEqual(0.65);

    // Edge and separator tokens in the dark glass block are neutral grayscale.
    for (const token of [
      "--island-border",
      "--island-specular",
      "--control-shadow",
      "--bubble-in-shadow",
      "--bubble-out-shadow",
      "--separator",
      "--separator-strong",
      "--border-subtle",
      "--border-control",
    ]) {
      const line = darkBlock.match(new RegExp(`${token}:\\s*([^;]+);`))?.[1] ?? "";
      expect(line, `${token} missing in glass block`).not.toBe("");
      for (const [, r, g, b] of line.matchAll(/rgba\((\d+),\s*(\d+),\s*(\d+),/g)) {
        expect([g, b], `${token} is not grayscale`).toEqual([r, r]);
      }
    }
  });

  it("publishes the system appearance on the root element", async () => {
    const bridge = new MacGlassMockBridge();
    await renderApp(bridge);
    await waitFor(() => {
      expect(["light", "dark"]).toContain(document.documentElement.dataset.appearance);
    });
    delete document.documentElement.dataset.appearance;
  });

  it("keeps active chat row and rail tab glass-island registration in non-glass themes", async () => {
    window.localStorage.setItem("homies-theme", "dark");
    const bridge = new MacGlassMockBridge();
    const { container } = await renderApp(bridge);

    await waitFor(() => {
      expect(document.documentElement.dataset.theme).toBe("dark");
    });
    const activeRow = container.querySelector(".chat-row.active");
    expect(activeRow).toHaveAttribute("data-glass-island", "active-chat-row");
    expect(activeRow).toHaveAttribute("data-glass-layer", "2");
    expect(container.querySelector('[data-glass-island="active-rail-tab"]')).not.toBeNull();
  });

  it("mounts stacked Layer 1..3 glass islands in glass theme and isolates per-gateway model catalogs", async () => {
    window.localStorage.setItem("homies-theme", "glass");
    const bridge = new MacGlassMockBridge();
    const { container } = await renderApp(bridge);

    await waitFor(() => {
      expect(document.documentElement.dataset.theme).toBe("glass");
      expect(document.documentElement.dataset.renderMode).toBe("native");
    });

    const layer1Islands = container.querySelectorAll('[data-glass-layer="1"]');
    expect(layer1Islands.length).toBeGreaterThanOrEqual(4);

    // Group room keeps the active chat row as a dark inset, not a Layer 2 glass island.
    const activeRow = container.querySelector<HTMLElement>(".chat-row.active");
    expect(activeRow).not.toBeNull();
    expect(activeRow).not.toHaveAttribute("data-glass-island");
    expect(activeRow).not.toHaveAttribute("data-glass-layer");
    expect(container.querySelector('[data-glass-island="active-rail-tab"]')).toBeNull();
    expect(container.querySelector('[data-glass-island="active-gw-tab"]')).toBeNull();
    expect(container.querySelector('[data-glass-island="active-rail-glass"]')).toBeNull();
    expect(screen.queryByLabelText("Model and reasoning settings")).toBeNull();

    // Switch to atlas direct chat -> shows atlas gateway's Cedar/Anthropic/Google models.
    const sidebar = screen.getByRole("complementary", { name: "Conversations" });
    fireEvent.click(within(sidebar).getByText("atlas Workspace"));
    const trigger = await screen.findByLabelText("Model and reasoning settings");
    fireEvent.click(trigger);
    const sheet = await screen.findByRole("dialog", { name: "Gateway model and reasoning selector" });
    expect(sheet.getAttribute("data-glass-layer")).toBe("3");
    expect(within(sheet).getByText("group/swift")).toBeInTheDocument();
    expect(within(sheet).queryByText("qwen3-32b")).toBeNull();

    // Switch to boreal direct chat -> swaps cleanly to boreal's own catalog without cross-gateway leak.
    fireEvent.click(within(sidebar).getByText("VPS Honcho Check"));
    const vpsTrigger = await screen.findByLabelText("Model and reasoning settings");
    fireEvent.click(vpsTrigger);
    const vpsSheet = await screen.findByRole("dialog", { name: "Gateway model and reasoning selector" });
    expect(within(vpsSheet).getByText("qwen3-32b")).toBeInTheDocument();
    expect(within(vpsSheet).queryByText("group/swift")).toBeNull();
  });
});
