import { act } from "@testing-library/react";
import { vi } from "vitest";
import { useGlassIslands } from "../hooks/useGlassIslands";
import {
  MockCoreBridge,
  type CoreBridge,
  type RenderMode,
  type ThemeMode,
} from "../ipc/bridge";
import type {
  AppStateSnapshot,
  UnifiedConversationSummary,
  UnifiedMessage,
} from "../types/core";

export interface BoxInit {
  x: number;
  y: number;
  width: number;
  height: number;
}

export function makeRect({ x, y, width, height }: BoxInit): DOMRect {
  return {
    x,
    y,
    left: x,
    top: y,
    right: x + width,
    bottom: y + height,
    width,
    height,
    toJSON: () => ({ x, y, width, height }),
  } as DOMRect;
}

export function dispatchAnimation(
  el: Element,
  type: string,
  animationName = "bubbleInSpring",
) {
  const ev = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(ev, "animationName", { value: animationName });
  el.dispatchEvent(ev);
}

export function dispatchTransition(
  el: Element,
  type: string,
  propertyName = "transform",
) {
  const ev = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(ev, "propertyName", { value: propertyName });
  el.dispatchEvent(ev);
}

export class ManualRaf {
  private nextId = 1;
  private queue = new Map<number, FrameRequestCallback>();
  public now = 100;

  install() {
    vi.spyOn(performance, "now").mockImplementation(() => this.now);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = this.nextId++;
      this.queue.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      this.queue.delete(id);
    });
  }

  get pendingCount(): number {
    return this.queue.size;
  }

  step(advanceMs = 16) {
    this.now += advanceMs;
    const entries = Array.from(this.queue.entries());
    this.queue.clear();
    for (const [, cb] of entries) {
      cb(this.now);
    }
  }

  async stepAndSettle(advanceMs = 16) {
    await act(async () => {
      this.step(advanceMs);
      await Promise.resolve();
      await Promise.resolve();
    });
  }
}

export async function loadTimelineFixture(): Promise<{
  snapshot: AppStateSnapshot;
  directConversation: UnifiedConversationSummary;
  secondConversation: UnifiedConversationSummary;
  messages: UnifiedMessage[];
}> {
  const bridge = new MockCoreBridge();
  let snapshot = await bridge.getSnapshot();
  const first = snapshot.conversations[0];
  if (first && snapshot.open_conversation_id !== first.id) {
    await bridge.dispatch({ command: "open_conversation", conversation_id: first.id });
    snapshot = await bridge.getSnapshot();
  }
  const baseConv = snapshot.conversations[0]!;
  const directConversation: UnifiedConversationSummary = {
    ...baseConv,
    kind: "direct",
    working: false,
    blocked: false,
    waiting_count: 0,
  };
  const secondConversation: UnifiedConversationSummary = {
    ...(snapshot.conversations[1] ?? baseConv),
    id: "conv-switch-target",
    title: "Target Thread",
    kind: "direct",
    working: false,
    blocked: false,
    waiting_count: 0,
  };
  const baseMsg = snapshot.open_messages[0]!;
  const messages: UnifiedMessage[] = [
    { ...baseMsg, id: "m-1", text: "First line", is_outgoing: false },
    { ...baseMsg, id: "m-2", text: "Last visible line", is_outgoing: true },
  ];
  return { snapshot, directConversation, secondConversation, messages };
}

export function GlassProbe({
  bridge,
  renderMode = "native",
  theme = "glass",
  layoutKey = "1:main:std:details:::",
}: {
  bridge: CoreBridge;
  renderMode?: RenderMode;
  theme?: ThemeMode;
  layoutKey?: string;
}) {
  useGlassIslands(bridge, theme, renderMode, layoutKey, "0.35:false");
  return null;
}
