import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ChatTimeline } from "../components/ChatTimeline";
import { MockCoreBridge, type GlassIslandRect } from "../ipc/bridge";
import type { UnifiedMessage } from "../types/core";
import {
  dispatchAnimation,
  dispatchTransition,
  GlassProbe,
  loadTimelineFixture,
  makeRect,
  ManualRaf,
  type BoxInit,
} from "./glassLayoutHelpers";

describe("Native glass geometry scheduling and floating timeline composer dock", () => {
  let raf: ManualRaf;

  beforeEach(() => {
    window.__TAURI_INTERNALS__ = {};
    raf = new ManualRaf();
    raf.install();
  });

  afterEach(() => {
    cleanup();
    delete window.__TAURI_INTERNALS__;
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("tracks moving bubbleInSpring glass without polling stationary history and settles on animationend", async () => {
    const syncCalls: GlassIslandRect[][] = [];
    const bridge: import("../ipc/bridge").CoreBridge = new MockCoreBridge();
    bridge.syncGlassIslands = vi.fn(async (islands: GlassIslandRect[]) => {
      syncCalls.push(islands.map((item) => ({ ...item })));
    });

    const host = document.createElement("div");
    host.innerHTML = `
      <div data-glass-clip="true" id="clip">
        <div id="inner">
          <article data-glass-island="msg-old" data-glass-layer="2" data-glass-variant="bubble-in"></article>
          <article data-glass-island="msg-far"></article>
          <article data-glass-island="msg-live" data-glass-layer="2" data-glass-variant="bubble-in"></article>
        </div>
      </div>
    `;
    document.body.appendChild(host);

    const clipEl = host.querySelector<HTMLElement>("#clip")!;
    const oldEl = host.querySelector<HTMLElement>('[data-glass-island="msg-old"]')!;
    const liveEl = host.querySelector<HTMLElement>('[data-glass-island="msg-live"]')!;
    const far = host.querySelector<HTMLElement>('[data-glass-island="msg-far"]')!;
    const measureFar = vi.spyOn(far, "getBoundingClientRect").mockReturnValue(
      makeRect({ x: 360, y: -3000, width: 280, height: 72 }),
    );

    let liveRect: BoxInit = { x: 360, y: 217, width: 305, height: 116 };
    let oldMeasureCalls = 0;

    vi.spyOn(clipEl, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 340, y: 12, width: 960, height: 796 }),
    );
    vi.spyOn(oldEl, "getBoundingClientRect").mockImplementation(() => {
      oldMeasureCalls += 1;
      return makeRect({ x: 360, y: 90, width: 280, height: 72 });
    });
    vi.spyOn(liveEl, "getBoundingClientRect").mockImplementation(() => makeRect(liveRect));

    render(<GlassProbe bridge={bridge} />);
    await raf.stepAndSettle(7);

    expect(syncCalls).toHaveLength(1);
    expect(syncCalls[0].find((i) => i.id === "msg-live")).toMatchObject({ y: 217, width: 305, height: 116 });
    expect(raf.pendingCount).toBe(0);

    const baselineOldCalls = oldMeasureCalls;
    measureFar.mockClear();
    act(() => dispatchAnimation(far, "animationstart", "bubbleOutSpring"));
    act(() => dispatchAnimation(liveEl, "animationstart", "bubbleInSpring"));
    expect(raf.pendingCount).toBe(1);

    liveRect = { x: 360, y: 238, width: 318, height: 121 };
    await raf.stepAndSettle(120);
    expect(oldMeasureCalls).toBe(baselineOldCalls);
    expect(measureFar).not.toHaveBeenCalled();
    act(() => dispatchAnimation(far, "animationend", "bubbleOutSpring"));
    expect(syncCalls.at(-1)?.find((i) => i.id === "msg-live")).toMatchObject({ y: 238, width: 318, height: 121 });
    expect(raf.pendingCount).toBe(1);

    liveRect = { x: 360, y: 251, width: 322, height: 123 };
    act(() => dispatchAnimation(liveEl, "animationend", "bubbleInSpring"));
    await raf.stepAndSettle(220);

    expect(syncCalls.at(-1)?.find((i) => i.id === "msg-live")).toMatchObject({ y: 251, width: 322, height: 123 });
    expect(measureFar).toHaveBeenCalled();
    expect(raf.pendingCount).toBe(0);
    host.remove();
  });

  it("captures final frame on transition/animation cancellation and ignores non-geometric transitions", async () => {
    const syncCalls: GlassIslandRect[][] = [];
    const bridge: import("../ipc/bridge").CoreBridge = new MockCoreBridge();
    bridge.syncGlassIslands = vi.fn(async (islands: GlassIslandRect[]) => {
      syncCalls.push(islands);
    });

    const island = document.createElement("div");
    island.dataset.glassIsland = "composer";
    island.dataset.glassLayer = "2";
    let rect: BoxInit = { x: 350, y: 746, width: 620, height: 56 };
    vi.spyOn(island, "getBoundingClientRect").mockImplementation(() => makeRect(rect));
    document.body.appendChild(island);

    render(<GlassProbe bridge={bridge} />);
    await raf.stepAndSettle();
    expect(raf.pendingCount).toBe(0);

    act(() => {
      dispatchTransition(island, "transitionstart", "opacity");
      dispatchAnimation(island, "animationstart", "homiesToolShimmer");
    });
    expect(raf.pendingCount).toBe(0);

    act(() => dispatchTransition(island, "transitionstart", "transform"));
    expect(raf.pendingCount).toBe(1);

    rect = { x: 350, y: 734, width: 620, height: 68 };
    act(() => dispatchTransition(island, "transitioncancel", "transform"));
    await raf.stepAndSettle();

    expect(syncCalls.at(-1)?.[0]).toMatchObject({ id: "composer", y: 734, height: 68 });
    expect(raf.pendingCount).toBe(0);

    act(() => dispatchAnimation(island, "animationstart", "sheetInSpring"));
    expect(raf.pendingCount).toBe(1);
    rect = { x: 350, y: 746, width: 620, height: 56 };
    act(() => dispatchAnimation(island, "animationcancel", "sheetInSpring"));
    await raf.stepAndSettle();

    expect(syncCalls.at(-1)?.[0]).toMatchObject({ id: "composer", y: 746, height: 56 });
    expect(raf.pendingCount).toBe(0);
    island.remove();
  });

  it("preserves scroll-container glass clipping and syncs on style/content layout shifts", async () => {
    const syncCalls: GlassIslandRect[][] = [];
    const bridge: import("../ipc/bridge").CoreBridge = new MockCoreBridge();
    bridge.syncGlassIslands = vi.fn(async (islands: GlassIslandRect[]) => {
      syncCalls.push(islands);
    });

    const stage = document.createElement("section");
    stage.dataset.glassIsland = "stage";
    stage.dataset.glassLayer = "1";
    stage.innerHTML = `
      <div data-glass-clip="true" id="scroll-clip">
        <div id="scroll-inner">
          <article data-glass-island="msg-offscreen" data-glass-layer="2"></article>
          <article data-glass-island="msg-clipped" data-glass-layer="2"></article>
        </div>
      </div>
    `;
    document.body.appendChild(stage);

    const clip = stage.querySelector<HTMLElement>("#scroll-clip")!;
    const offscreen = stage.querySelector<HTMLElement>('[data-glass-island="msg-offscreen"]')!;
    const clipped = stage.querySelector<HTMLElement>('[data-glass-island="msg-clipped"]')!;

    let clippedTop = 740;
    vi.spyOn(stage, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 340, y: 10, width: 960, height: 800 }),
    );
    vi.spyOn(clip, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 340, y: 10, width: 960, height: 800 }),
    );
    vi.spyOn(offscreen, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 360, y: -140, width: 300, height: 80 }),
    );
    vi.spyOn(clipped, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 360, y: clippedTop, width: 300, height: 100 }),
    );

    render(<GlassProbe bridge={bridge} />);
    await raf.stepAndSettle();

    expect(syncCalls[0].map((i) => i.id)).toEqual(["stage", "msg-clipped"]);
    expect(syncCalls[0].find((i) => i.id === "msg-clipped")).toMatchObject({
      y: 740,
      height: 70,
    });

    clippedTop = 700;
    await act(async () => {
      stage.style.setProperty("--timeline-chrome-height", "88px");
      await Promise.resolve();
    });
    await raf.stepAndSettle();

    expect(syncCalls.at(-1)?.find((i) => i.id === "msg-clipped")).toMatchObject({
      y: 700,
      height: 100,
    });
    stage.remove();
  });

  it("serializes in-flight IPC calls in order and retries lost updates after rejection", async () => {
    const bridge: import("../ipc/bridge").CoreBridge = new MockCoreBridge();
    const resolvers: Array<{ resolve: () => void; reject: (err: Error) => void }> = [];
    const delivered: Array<{ y: number; nativeMode: boolean }> = [];

    bridge.syncGlassIslands = vi.fn(
      (islands, _theme, nativeMode) =>
        new Promise<void>((resolve, reject) => {
          const y = islands[0]?.y ?? -1;
          resolvers.push({
            resolve: () => {
              delivered.push({ y, nativeMode });
              resolve();
            },
            reject,
          });
        }),
    );

    const island = document.createElement("div");
    island.dataset.glassIsland = "msg-order";
    let yPos = 217;
    vi.spyOn(island, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 360, y: yPos, width: 320, height: 120 }),
    );
    document.body.appendChild(island);

    const { rerender, unmount } = render(<GlassProbe bridge={bridge} />);
    act(() => raf.step());
    expect(bridge.syncGlassIslands).toHaveBeenCalledTimes(1);

    yPos = 235;
    act(() => {
      window.dispatchEvent(new Event("resize"));
      raf.step();
    });
    yPos = 251;
    act(() => {
      window.dispatchEvent(new Event("resize"));
      raf.step();
    });
    expect(bridge.syncGlassIslands).toHaveBeenCalledTimes(1);

    await act(async () => {
      resolvers.shift()!.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(bridge.syncGlassIslands).toHaveBeenCalledTimes(2);

    await act(async () => {
      resolvers.shift()!.reject(new Error("transient ipc failure"));
      await Promise.resolve();
      await Promise.resolve();
    });
    act(() => raf.step());
    expect(bridge.syncGlassIslands).toHaveBeenCalledTimes(3);

    await act(async () => {
      resolvers.shift()!.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(delivered).toEqual([
      { y: 217, nativeMode: true },
      { y: 251, nativeMode: true },
    ]);

    rerender(<GlassProbe bridge={bridge} renderMode="standard" />);
    await act(async () => {
      resolvers.shift()!.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(delivered.at(-1)).toEqual({ y: -1, nativeMode: false });

    const callsBeforeUnmount = vi.mocked(bridge.syncGlassIslands).mock.calls.length;
    unmount();
    act(() => {
      window.dispatchEvent(new Event("resize"));
      raf.step();
    });
    expect(bridge.syncGlassIslands).toHaveBeenCalledTimes(callsBeforeUnmount);
    island.remove();
  });

  it("respects prefers-reduced-motion without running multi-frame animation loops", async () => {
    let changeHandler: ((ev: MediaQueryListEvent) => void) | null = null;
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query.includes("prefers-reduced-motion"),
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: (_evt: string, cb: EventListenerOrEventListenerObject) => {
        changeHandler = cb as (ev: MediaQueryListEvent) => void;
      },
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));

    const bridge: import("../ipc/bridge").CoreBridge = new MockCoreBridge();
    bridge.syncGlassIslands = vi.fn(async () => {});

    const island = document.createElement("div");
    island.dataset.glassIsland = "msg-rm";
    vi.spyOn(island, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 360, y: 251, width: 322, height: 123 }),
    );
    document.body.appendChild(island);

    render(<GlassProbe bridge={bridge} />);
    await raf.stepAndSettle();
    expect(raf.pendingCount).toBe(0);

    act(() => dispatchAnimation(island, "animationstart", "bubbleInSpring"));
    expect(raf.pendingCount).toBe(0);
    expect(changeHandler).not.toBeNull();
    island.remove();
  });

  it.each([0, 56, -56])("preserves the history anchor when the floating dock changes by %i px", async (delta) => {
    const { snapshot, directConversation, secondConversation, messages } =
      await loadTimelineFixture();
    const onDispatch = vi.fn(async () => {});

    let chromeBoxHeight = 52;
    let dockBoxHeight = 92;

    const baseProps = {
      gateways: snapshot.gateways,
      hasMoreHistory: true,
      streamingThinking: "",
      streamingText: "",
      toolEvents: [],
      waitingItems: [],
      replyTarget: null,
      onSetReplyTarget: vi.fn(),
      searchOpen: false,
      onOpenSearch: vi.fn(),
      onCloseSearch: vi.fn(),
      inspectorOpen: false,
      onToggleInspector: vi.fn(),
      bannerError: null,
      onDismissError: vi.fn(),
      onDispatch,
    };

    const { container, rerender } = render(<ChatTimeline {...baseProps} conversation={directConversation} messages={messages} />);
    const stage = container.querySelector<HTMLElement>(".timeline-stage")!;
    const chrome = container.querySelector<HTMLElement>(".timeline-chrome")!;
    const scrollEl = container.querySelector<HTMLElement>(".timeline-messages")!;
    const dock = screen.getByTestId("timeline-composer-dock");

    expect(scrollEl.dataset.glassClip).toBe("true");
    expect(dock.querySelector('[data-glass-island="composer"]')).not.toBeNull();

    vi.spyOn(chrome, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 340, y: 10, width: 960, height: chromeBoxHeight }),
    );
    vi.spyOn(dock, "getBoundingClientRect").mockImplementation(() =>
      makeRect({ x: 340, y: 718, width: 960, height: dockBoxHeight }),
    );

    let scrollHeightValue = 1200;
    Object.defineProperty(scrollEl, "clientHeight", { value: 800, configurable: true });
    Object.defineProperty(scrollEl, "scrollHeight", {
      get: () => scrollHeightValue,
      configurable: true,
    });

    act(() => window.dispatchEvent(new Event("resize")));
    expect(stage.style.getPropertyValue("--timeline-chrome-height")).toBe("52px");
    expect(stage.style.getPropertyValue("--timeline-composer-height")).toBe("92px");
    expect(scrollEl.scrollTop).toBe(1200);

    dockBoxHeight = 148;
    scrollHeightValue = 1256;
    const textarea = screen.getByLabelText("Message composer") as HTMLTextAreaElement;
    Object.defineProperty(textarea, "scrollHeight", { value: 112, configurable: true });
    await act(async () => {
      fireEvent.change(textarea, { target: { value: "/" } });
      await Promise.resolve();
    });
    expect(textarea.style.height).toBe("112px");
    expect(stage.style.getPropertyValue("--timeline-composer-height")).toBe("148px");
    expect(scrollEl.scrollTop).toBe(1256);
    expect(container.textContent).toContain("/compact");

    scrollEl.scrollTop = 240;
    fireEvent.scroll(scrollEl);
    dockBoxHeight = 172;
    scrollHeightValue = 1320;
    rerender(
      <ChatTimeline
        {...baseProps}
        conversation={{ ...directConversation, working: true }}
        messages={messages}
        streamingText="Streaming reply..."
      />,
    );
    act(() => window.dispatchEvent(new Event("resize")));
    expect(dock.querySelector(".thinking-bubbles-dock")).not.toBeNull();
    expect(stage.style.getPropertyValue("--timeline-composer-height")).toBe("172px");
    expect(scrollEl.scrollTop).toBe(240);

    scrollEl.scrollTop = 40;
    fireEvent.scroll(scrollEl);
    expect(onDispatch).toHaveBeenCalledWith({
      command: "load_more_messages",
      conversation_id: directConversation.id,
    });

    dockBoxHeight += delta;
    scrollHeightValue += delta;
    act(() => window.dispatchEvent(new Event("resize")));
    expect(scrollEl.scrollTop).toBe(40);
    scrollHeightValue += 300;
    const prepended: UnifiedMessage[] = [
      { ...messages[0], id: "m-0", text: "Prepended history" },
      ...messages,
    ];
    rerender(<ChatTimeline {...baseProps} conversation={directConversation} messages={prepended} />);
    expect(scrollEl.scrollTop).toBe(340);

    chromeBoxHeight = 94;
    scrollHeightValue = 980;
    rerender(
      <ChatTimeline
        {...baseProps}
        conversation={secondConversation}
        messages={messages}
        searchOpen
        isFloatingWindow
      />,
    );
    act(() => window.dispatchEvent(new Event("resize")));
    expect(stage.style.getPropertyValue("--timeline-chrome-height")).toBe("94px");
    expect(scrollEl.scrollTop).toBe(980);
  });
});
