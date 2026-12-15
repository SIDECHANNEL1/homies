import { useEffect, useRef, useState } from "react";

/**
 * Spike only: reserves a rectangle in the React layout and asks the Rust shell to
 * place a native Loom `NSView` over it. The panel itself is Core Animation, so it
 * draws above this webview; this element is the geometry anchor, not the renderer.
 *
 * Cmd+Shift+L toggles it. Esc or the shortcut again closes it.
 */
interface LoomPanelSpikeProps {
  /** .loom document path; the shell falls back to LOOM_PANEL_DOC. */
  documentPath?: string;
  onError?: (message: string) => void;
}

type Rect = { x: number; y: number; width: number; height: number };

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke: call } = await import("@tauri-apps/api/core");
  return call<T>(command, args);
}

export function LoomPanelSpike({ documentPath, onError }: LoomPanelSpikeProps) {
  const [active, setActive] = useState(() => import.meta.env.VITE_LOOM_PANEL === "1");
  const anchorRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const mod = event.metaKey || event.ctrlKey;
      if (mod && event.shiftKey && event.key.toLowerCase() === "l") {
        event.preventDefault();
        setActive((value) => !value);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let opened = false;

    const fail = (error: unknown) => {
      if (!disposed) onError?.(String(error));
    };

    const measure = (): Rect | null => {
      const node = anchorRef.current;
      if (!node) return null;
      const rect = node.getBoundingClientRect();
      if (rect.width < 40 || rect.height < 40) return null;
      return {
        x: Math.round(rect.left),
        y: Math.round(rect.top),
        width: Math.round(rect.width),
        height: Math.round(rect.height),
      };
    };

    const syncFrame = () => {
      if (!opened) return;
      const rect = measure();
      if (rect) void invoke("loom_panel_set_frame", rect).catch(fail);
    };

    const open = async () => {
      const rect = measure();
      if (!rect) return;
      try {
        await invoke("loom_panel_open", { ...rect, path: documentPath });
        opened = true;
      } catch (error) {
        fail(error);
      }
    };

    void open();

    const node = anchorRef.current;
    const observer = node ? new ResizeObserver(syncFrame) : null;
    if (node && observer) observer.observe(node);
    window.addEventListener("resize", syncFrame);

    return () => {
      disposed = true;
      observer?.disconnect();
      window.removeEventListener("resize", syncFrame);
      if (opened) void invoke("loom_panel_close").catch(() => undefined);
    };
  }, [active, documentPath, onError]);

  if (!active) return null;

  return (
    <div
      ref={anchorRef}
      data-testid="loom-panel-anchor"
      aria-hidden="true"
      style={{
        position: "fixed",
        top: 96,
        right: 24,
        width: 420,
        height: 620,
        borderRadius: 18,
        border: "1px dashed rgba(51, 144, 236, 0.55)",
        pointerEvents: "none",
      }}
    />
  );
}
