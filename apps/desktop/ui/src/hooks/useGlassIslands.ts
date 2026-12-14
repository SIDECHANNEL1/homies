import { useEffect, useRef } from "react";
import {
  isTauriEnvironment,
  type CoreBridge,
  type GlassIslandRect,
  type RenderMode,
  type ThemeMode,
} from "../ipc/bridge";
import {
  enqueueCoordinatorSync,
  hasOnlyInfiniteIterations,
  measureIslandElement,
  NON_GEOMETRIC_PROPERTIES,
  PAINT_ONLY_ANIMATIONS,
  parseMaxMotionMs,
  resolveMovingGlassIslands,
  syncResizeObserverTargets,
  type IslandSlot,
  type SyncCoordinator,
} from "./glassIslandGeometry";

export function useGlassIslands(
  bridge: CoreBridge,
  theme: ThemeMode,
  renderMode: RenderMode,
  layoutKey: string,
  glassEnvKey = "",
) {
  const coordinatorRef = useRef<SyncCoordinator>({
    bridge: null,
    inFlight: false,
    inFlightSignature: null,
    committedSignature: "",
    pending: null,
    retriedSignature: null,
    disposed: false,
    onRetryNeeded: null,
  });

  useEffect(() => {
    const coordinator = coordinatorRef.current;
    coordinator.disposed = false;
    return () => {
      coordinator.disposed = true;
      coordinator.pending = null;
      coordinator.onRetryNeeded = null;
    };
  }, []);

  useEffect(() => {
    if (!isTauriEnvironment() || !bridge.syncGlassIslands) return;

    const coordinator = coordinatorRef.current;
    if (coordinator.bridge !== bridge) {
      coordinator.bridge = bridge;
      coordinator.inFlight = false;
      coordinator.inFlightSignature = null;
      coordinator.committedSignature = "";
      coordinator.pending = null;
      coordinator.retriedSignature = null;
    }

    const enqueueSync = (islands: GlassIslandRect[], nativeActive: boolean) => {
      const signature = JSON.stringify({ islands, theme, nativeActive, glassEnvKey });
      enqueueCoordinatorSync(coordinator, { islands, theme, nativeActive, signature });
    };

    const nativeActive = renderMode === "native";
    if (!nativeActive) {
      const retryClear = () => enqueueSync([], false);
      coordinator.onRetryNeeded = retryClear;
      enqueueSync([], false);
      return () => {
        if (coordinator.onRetryNeeded === retryClear) {
          coordinator.onRetryNeeded = null;
        }
      };
    }

    let effectDisposed = false;
    let rafId = 0;
    let needsFullMeasure = true;
    let slots: IslandSlot[] = [];
    let slotByEl = new Map<HTMLElement, IslandSlot>();
    let distantBubbles = new WeakSet<HTMLElement>();
    const activeMotions = new Map<HTMLElement, Map<string, number>>();
    const observedTargets = new Set<Element>();

    const mql =
      typeof window.matchMedia === "function"
        ? window.matchMedia("(prefers-reduced-motion: reduce)")
        : null;
    let prefersReducedMotion = Boolean(mql?.matches);

    const addMotionToken = (el: HTMLElement, token: string, expiresAt: number) => {
      if (prefersReducedMotion || effectDisposed) return;
      let tokens = activeMotions.get(el);
      if (!tokens) {
        tokens = new Map<string, number>();
        activeMotions.set(el, tokens);
      }
      tokens.set(token, Math.max(tokens.get(token) ?? 0, expiresAt));
    };

    const removeMotionToken = (el: HTMLElement, prefix: string, exactToken?: string) => {
      const tokens = activeMotions.get(el);
      if (!tokens) return;
      if (exactToken && tokens.has(exactToken)) {
        tokens.delete(exactToken);
      } else {
        for (const key of Array.from(tokens.keys())) {
          if (key.startsWith(prefix)) tokens.delete(key);
        }
      }
      if (tokens.size === 0) activeMotions.delete(el);
    };

    const pruneMotions = (now: number): boolean => {
      let structuralOrExpired = false;
      for (const [el, tokens] of Array.from(activeMotions.entries())) {
        if (!el.isConnected) {
          activeMotions.delete(el);
          structuralOrExpired = true;
          continue;
        }
        for (const [key, exp] of Array.from(tokens.entries())) {
          if (now >= exp) {
            tokens.delete(key);
            structuralOrExpired = true;
          }
        }
        if (tokens.size === 0) activeMotions.delete(el);
      }
      return structuralOrExpired;
    };

    const flush = () => {
      rafId = 0;
      if (effectDisposed) return;
      const now = typeof performance !== "undefined" ? performance.now() : Date.now();
      if (pruneMotions(now)) {
        needsFullMeasure = true;
      }

      const clipCache = new Map<HTMLElement, DOMRect>();
      let runFull = needsFullMeasure || slots.length === 0;

      if (!runFull && activeMotions.size > 0) {
        for (const movingEl of activeMotions.keys()) {
          if (!movingEl.isConnected || !slotByEl.has(movingEl)) {
            runFull = true;
            break;
          }
        }
      }

      if (runFull) {
        needsFullMeasure = false;
        distantBubbles = new WeakSet<HTMLElement>();
        const nextSlots: IslandSlot[] = [];
        const nextMap = new Map<HTMLElement, IslandSlot>();
        for (const el of document.querySelectorAll<HTMLElement>("[data-glass-island]")) {
          const id = el.dataset.glassIsland;
          if (!id) continue;
          const slot: IslandSlot = {
            el,
            id,
            rect: measureIslandElement(el, id, clipCache, distantBubbles),
          };
          nextSlots.push(slot);
          nextMap.set(el, slot);
        }
        slots = nextSlots;
        slotByEl = nextMap;
      } else if (activeMotions.size > 0) {
        for (const [movingEl, motions] of activeMotions) {
          const slot = slotByEl.get(movingEl);
          // Scroll, layout changes and animation settlement always remeasure.
          if (!slot?.rect && distantBubbles.has(movingEl) &&
              [...motions.keys()].every(key => /^(anim|wa):bubble(In|Out)Spring$/.test(key))) continue;
          if (slot) {
            slot.rect = measureIslandElement(slot.el, slot.id, clipCache);
          }
        }
      }

      const islands: GlassIslandRect[] = [];
      for (const slot of slots) {
        if (slot.rect) islands.push(slot.rect);
      }
      enqueueSync(islands, true);

      if (activeMotions.size > 0 && !prefersReducedMotion && !effectDisposed) {
        rafId = requestAnimationFrame(flush);
      }
    };

    const scheduleFlush = (full = true) => {
      if (effectDisposed) return;
      if (full) needsFullMeasure = true;
      if (!rafId) {
        rafId = requestAnimationFrame(flush);
      }
    };

    const retryNative = () => scheduleFlush(true);
    coordinator.onRetryNeeded = retryNative;

    const trackWebAnimationsOnIsland = (el: HTMLElement) => {
      if (prefersReducedMotion || typeof el.getAnimations !== "function") return;
      const now = typeof performance !== "undefined" ? performance.now() : Date.now();
      for (const anim of el.getAnimations()) {
        if (anim.playState !== "running" && !anim.pending) continue;
        const animName = (anim as { animationName?: string }).animationName ?? "";
        if (animName && PAINT_ONLY_ANIMATIONS.has(animName)) continue;
        const timing = anim.effect?.getTiming?.();
        if (timing?.iterations === Infinity) continue;
        const dur = typeof timing?.duration === "number" ? timing.duration : 500;
        const delay = typeof timing?.delay === "number" && timing.delay > 0 ? timing.delay : 0;
        const token = `wa:${animName || "motion"}`;
        addMotionToken(el, token, now + Math.min(2000, dur + delay + 120));
        const onSettled = () => {
          if (effectDisposed) return;
          removeMotionToken(el, "wa:", token);
          scheduleFlush(true);
        };
        void anim.finished?.then(onSettled, onSettled);
      }
    };

    for (const el of document.querySelectorAll<HTMLElement>("[data-glass-island]")) {
      trackWebAnimationsOnIsland(el);
    }
    scheduleFlush(true);

    const resizeObserver =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => scheduleFlush(true))
        : null;
    syncResizeObserverTargets(resizeObserver, observedTargets);

    const mutationObserver =
      typeof MutationObserver !== "undefined"
        ? new MutationObserver((records) => {
            let structureChanged = false;
            for (const rec of records) {
              if (rec.type === "childList") {
                structureChanged = true;
                for (const node of Array.from(rec.addedNodes)) {
                  if (!(node instanceof HTMLElement)) continue;
                  if (node.hasAttribute("data-glass-island")) {
                    trackWebAnimationsOnIsland(node);
                  }
                  for (const nested of node.querySelectorAll<HTMLElement>("[data-glass-island]")) {
                    trackWebAnimationsOnIsland(nested);
                  }
                }
              } else if (
                rec.attributeName === "data-glass-island" ||
                rec.attributeName === "data-glass-clip"
              ) {
                structureChanged = true;
              }
            }
            if (structureChanged) {
              syncResizeObserverTargets(resizeObserver, observedTargets);
            }
            scheduleFlush(true);
          })
        : null;

    mutationObserver?.observe(document.body, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: [
        "data-glass-island",
        "data-glass-layer",
        "data-glass-variant",
        "data-glass-interactive",
        "data-glass-clip",
        "class",
        "style",
      ],
    });

    const onAnimationStart = (event: Event) => {
      if (prefersReducedMotion) return;
      const animName = (event as AnimationEvent).animationName ?? "";
      if (animName && PAINT_ONLY_ANIMATIONS.has(animName)) return;
      const islands = resolveMovingGlassIslands(event.target);
      if (islands.length === 0) return;
      const style = getComputedStyle(event.target as HTMLElement);
      if (hasOnlyInfiniteIterations(style.animationIterationCount)) return;
      const now = typeof performance !== "undefined" ? performance.now() : Date.now();
      const maxMs = parseMaxMotionMs(style.animationDuration, style.animationDelay, 520);
      const token = `anim:${animName || "default"}`;
      for (const el of islands) addMotionToken(el, token, now + maxMs);
      scheduleFlush(false);
    };

    const onAnimationFinish = (event: Event) => {
      const animName = (event as AnimationEvent).animationName ?? "";
      if (animName && PAINT_ONLY_ANIMATIONS.has(animName)) return;
      const islands = resolveMovingGlassIslands(event.target);
      if (islands.length === 0) return;
      for (const el of islands) {
        removeMotionToken(el, "anim:", animName ? `anim:${animName}` : undefined);
        removeMotionToken(el, "wa:", animName ? `wa:${animName}` : undefined);
      }
      scheduleFlush(true);
    };

    const onTransitionStart = (event: Event) => {
      if (prefersReducedMotion) return;
      const prop = (event as TransitionEvent).propertyName ?? "";
      if (prop && NON_GEOMETRIC_PROPERTIES.has(prop)) return;
      const islands = resolveMovingGlassIslands(event.target);
      if (islands.length === 0) return;
      const style = getComputedStyle(event.target as HTMLElement);
      const now = typeof performance !== "undefined" ? performance.now() : Date.now();
      const maxMs = parseMaxMotionMs(style.transitionDuration, style.transitionDelay, 420);
      const token = `trans:${prop || "default"}`;
      for (const el of islands) addMotionToken(el, token, now + maxMs);
      scheduleFlush(false);
    };

    const onTransitionFinish = (event: Event) => {
      const prop = (event as TransitionEvent).propertyName ?? "";
      if (prop && NON_GEOMETRIC_PROPERTIES.has(prop)) return;
      const islands = resolveMovingGlassIslands(event.target);
      if (islands.length === 0) return;
      for (const el of islands) {
        removeMotionToken(el, "trans:", prop ? `trans:${prop}` : undefined);
      }
      scheduleFlush(true);
    };

    const onFullSync = () => scheduleFlush(true);
    const onReducedMotionChange = (ev: MediaQueryListEvent) => {
      prefersReducedMotion = ev.matches;
      if (prefersReducedMotion) activeMotions.clear();
      scheduleFlush(true);
    };

    window.addEventListener("resize", onFullSync);
    document.addEventListener("scroll", onFullSync, true);
    document.addEventListener("animationstart", onAnimationStart, true);
    document.addEventListener("animationend", onAnimationFinish, true);
    document.addEventListener("animationcancel", onAnimationFinish, true);
    document.addEventListener("transitionrun", onTransitionStart, true);
    document.addEventListener("transitionstart", onTransitionStart, true);
    document.addEventListener("transitionend", onTransitionFinish, true);
    document.addEventListener("transitioncancel", onTransitionFinish, true);
    mql?.addEventListener?.("change", onReducedMotionChange);
    document.fonts?.addEventListener?.("loadingdone", onFullSync);

    return () => {
      effectDisposed = true;
      if (rafId) cancelAnimationFrame(rafId);
      activeMotions.clear();
      if (coordinator.onRetryNeeded === retryNative) {
        coordinator.onRetryNeeded = null;
      }
      window.removeEventListener("resize", onFullSync);
      document.removeEventListener("scroll", onFullSync, true);
      document.removeEventListener("animationstart", onAnimationStart, true);
      document.removeEventListener("animationend", onAnimationFinish, true);
      document.removeEventListener("animationcancel", onAnimationFinish, true);
      document.removeEventListener("transitionrun", onTransitionStart, true);
      document.removeEventListener("transitionstart", onTransitionStart, true);
      document.removeEventListener("transitionend", onTransitionFinish, true);
      document.removeEventListener("transitioncancel", onTransitionFinish, true);
      mql?.removeEventListener?.("change", onReducedMotionChange);
      document.fonts?.removeEventListener?.("loadingdone", onFullSync);
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
    };
  }, [bridge, theme, renderMode, layoutKey, glassEnvKey]);
}
