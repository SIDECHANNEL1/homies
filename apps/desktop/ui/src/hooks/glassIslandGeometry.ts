import type {
  CoreBridge,
  GlassIslandRect,
  ThemeMode,
} from "../ipc/bridge";

interface ClippedBox {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface IslandSlot {
  el: HTMLElement;
  id: string;
  rect: GlassIslandRect | null;
}

export interface GlassSyncPayload {
  islands: GlassIslandRect[];
  theme: ThemeMode;
  nativeActive: boolean;
  signature: string;
}

export interface SyncCoordinator {
  bridge: CoreBridge | null;
  inFlight: boolean;
  inFlightSignature: string | null;
  committedSignature: string;
  pending: GlassSyncPayload | null;
  retriedSignature: string | null;
  disposed: boolean;
  onRetryNeeded: (() => void) | null;
}

export const NON_GEOMETRIC_PROPERTIES = new Set([
  "opacity",
  "color",
  "background",
  "background-color",
  "background-position",
  "border-color",
  "border-top-color",
  "border-right-color",
  "border-bottom-color",
  "border-left-color",
  "box-shadow",
  "text-shadow",
  "outline",
  "outline-color",
  "fill",
  "stroke",
  "filter",
  "backdrop-filter",
  "-webkit-backdrop-filter",
]);

export const PAINT_ONLY_ANIMATIONS = new Set([
  "homiesToolShimmer",
  "homiesTextShimmer",
  "homiesCallHaloPulse",
  "thinkingBubbleRim",
]);

function parseCssTimeMs(token: string): number {
  const trimmed = token.trim();
  if (!trimmed) return NaN;
  if (trimmed.endsWith("ms")) return Number.parseFloat(trimmed);
  if (trimmed.endsWith("s")) return Number.parseFloat(trimmed) * 1000;
  return NaN;
}

export function parseMaxMotionMs(
  durations: string,
  delays: string,
  fallbackMs: number,
): number {
  const durParts = durations ? durations.split(",") : [];
  const delayParts = delays ? delays.split(",") : [];
  let maxTotal = 0;
  let foundPositive = false;

  for (let i = 0; i < durParts.length; i += 1) {
    const d = parseCssTimeMs(durParts[i]);
    const delay =
      delayParts.length > 0 ? parseCssTimeMs(delayParts[i % delayParts.length]) : 0;
    if (Number.isFinite(d) && d > 0) {
      foundPositive = true;
      const total = d + (Number.isFinite(delay) && delay > 0 ? delay : 0);
      if (total > maxTotal) maxTotal = total;
    }
  }

  if (!foundPositive) return fallbackMs;
  return Math.min(2000, Math.round(maxTotal) + 120);
}

export function hasOnlyInfiniteIterations(iterationCount: string): boolean {
  if (!iterationCount) return false;
  const parts = iterationCount
    .split(",")
    .map((part) => part.trim().toLowerCase())
    .filter(Boolean);
  return parts.length > 0 && parts.every((part) => part === "infinite");
}

export function resolveMovingGlassIslands(target: EventTarget | null): HTMLElement[] {
  if (!(target instanceof HTMLElement)) return [];
  if (target.hasAttribute("data-glass-island")) return [target];
  const nested = target.querySelectorAll<HTMLElement>("[data-glass-island]");
  return nested.length > 0 ? Array.from(nested) : [];
}

function clipToScrollContainer(
  el: HTMLElement,
  box: DOMRect,
  clipCache: Map<HTMLElement, DOMRect>,
): ClippedBox | null {
  let left = box.left;
  let top = box.top;
  let right = box.right;
  let bottom = box.bottom;

  let parent = el.parentElement;
  while (parent) {
    if (parent.dataset.glassClip === "true") {
      let clip = clipCache.get(parent);
      if (!clip) {
        clip = parent.getBoundingClientRect();
        clipCache.set(parent, clip);
      }
      left = Math.max(left, clip.left);
      top = Math.max(top, clip.top);
      right = Math.min(right, clip.right);
      bottom = Math.min(bottom, clip.bottom);
    }
    parent = parent.parentElement;
  }
  const width = right - left;
  const height = bottom - top;
  if (width < 4 || height < 4) return null;
  return { left, top, width, height };
}

export function measureIslandElement(
  el: HTMLElement,
  id: string,
  clipCache: Map<HTMLElement, DOMRect>,
  distantBubbles?: WeakSet<HTMLElement>,
): GlassIslandRect | null {
  const rawBox = el.getBoundingClientRect();
  if (distantBubbles && id.startsWith("msg-")) {
    // The entrance springs translate up to 14px and scale from 0.92.
    // Include overshoot and height-dependent movement of very tall bubbles.
    const margin = 48 + rawBox.height * 0.15;
    if (rawBox.bottom < -margin || rawBox.top > window.innerHeight + margin) {
      distantBubbles.add(el);
    }
  }
  if (rawBox.width < 2 || rawBox.height < 2) return null;
  const box = clipToScrollContainer(el, rawBox, clipCache);
  if (!box) return null;

  const computedRadius = Number.parseFloat(getComputedStyle(el).borderTopLeftRadius);
  const radius = Number.isFinite(computedRadius) ? Math.round(computedRadius) : 16;
  const parsedLayer = Number.parseInt(el.dataset.glassLayer ?? "1", 10);
  const layer = Number.isFinite(parsedLayer) ? Math.min(3, Math.max(1, parsedLayer)) : 1;

  return {
    id,
    x: Math.round(box.left),
    y: Math.round(box.top),
    width: Math.round(box.width),
    height: Math.round(box.height),
    radius,
    variant: el.dataset.glassVariant ?? "regular",
    interactive: el.dataset.glassInteractive === "true",
    layer,
  };
}

export function syncResizeObserverTargets(
  observer: ResizeObserver | null,
  observed: Set<Element>,
) {
  if (!observer) return;
  const nextTargets = new Set<Element>();
  for (const el of document.querySelectorAll<HTMLElement>("[data-glass-island]")) {
    nextTargets.add(el);
  }
  for (const clip of document.querySelectorAll<HTMLElement>('[data-glass-clip="true"]')) {
    nextTargets.add(clip);
    for (const child of Array.from(clip.children)) {
      nextTargets.add(child);
    }
  }
  for (const existing of Array.from(observed)) {
    if (!existing.isConnected || !nextTargets.has(existing)) {
      observer.unobserve(existing);
      observed.delete(existing);
    }
  }
  for (const target of nextTargets) {
    if (!observed.has(target)) {
      observer.observe(target);
      observed.add(target);
    }
  }
}

export function enqueueCoordinatorSync(
  coordinator: SyncCoordinator,
  payload: GlassSyncPayload,
) {
  if (coordinator.retriedSignature && coordinator.retriedSignature !== payload.signature) {
    coordinator.retriedSignature = null;
  }

  const sendNow = (nextPayload: GlassSyncPayload) => {
    const syncFn = coordinator.bridge?.syncGlassIslands;
    if (coordinator.disposed || !syncFn) return;
    coordinator.inFlight = true;
    coordinator.inFlightSignature = nextPayload.signature;

    let promise: Promise<void>;
    try {
      promise = Promise.resolve(
        syncFn.call(
          coordinator.bridge,
          nextPayload.islands,
          nextPayload.theme,
          nextPayload.nativeActive,
        ),
      );
    } catch (err) {
      promise = Promise.reject(err);
    }

    void promise.then(
      () => {
        coordinator.inFlight = false;
        coordinator.inFlightSignature = null;
        coordinator.committedSignature = nextPayload.signature;
        coordinator.retriedSignature = null;
        if (coordinator.disposed) {
          coordinator.pending = null;
          return;
        }
        const queued = coordinator.pending;
        coordinator.pending = null;
        if (queued && queued.signature !== coordinator.committedSignature) {
          sendNow(queued);
        }
      },
      () => {
        coordinator.inFlight = false;
        coordinator.inFlightSignature = null;
        if (coordinator.disposed) {
          coordinator.pending = null;
          return;
        }
        const queued = coordinator.pending;
        coordinator.pending = null;
        if (queued) {
          sendNow(queued);
        } else if (coordinator.retriedSignature !== nextPayload.signature) {
          coordinator.retriedSignature = nextPayload.signature;
          coordinator.onRetryNeeded?.();
        }
      },
    );
  };

  if (!coordinator.inFlight) {
    if (payload.signature === coordinator.committedSignature) return;
    sendNow(payload);
    return;
  }
  if (payload.signature === coordinator.inFlightSignature && coordinator.pending === null) {
    return;
  }
  coordinator.pending = payload;
}
