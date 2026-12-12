import { useLayoutEffect, useRef, useState } from "react";
import type { RefObject } from "react";

/**
 * Tracks the rendered height of a pane's floating overlay chrome (top header
 * stack or bottom composer dock) so the scrolling content underneath reserves
 * the real measured inset rather than a fixed flex spacer.
 */
export function useChromeHeight<T extends HTMLElement>(): {
  chromeRef: RefObject<T | null>;
  chromeHeight: number;
} {
  const chromeRef = useRef<T | null>(null);
  const [chromeHeight, setChromeHeight] = useState(0);

  useLayoutEffect(() => {
    const el = chromeRef.current;
    if (!el) return;

    const apply = () => {
      const rectHeight = Math.round(el.getBoundingClientRect().height);
      const next = rectHeight > 0 ? rectHeight : Math.round(el.offsetHeight);
      setChromeHeight((prev) => (prev === next ? prev : next));
    };

    apply();

    const resizeObserver =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(apply) : null;
    resizeObserver?.observe(el);

    const mutationObserver =
      typeof MutationObserver !== "undefined" ? new MutationObserver(apply) : null;
    mutationObserver?.observe(el, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["style", "class", "hidden"],
    });

    window.addEventListener("resize", apply);
    return () => {
      window.removeEventListener("resize", apply);
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
    };
  }, []);

  return { chromeRef, chromeHeight };
}
