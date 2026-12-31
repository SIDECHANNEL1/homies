import { useCallback, useEffect, useState } from "react";
import { isTauriEnvironment, type CoreBridge, type RenderMode, type ThemeMode } from "../ipc/bridge";

const THEME_STORAGE_KEY = "homies-theme";
const RENDER_MODE_STORAGE_KEY = "homies-render-mode";
const MOTION_PREF_STORAGE_KEY = "homies-motion-pref";
const REDUCE_TRANSPARENCY_STORAGE_KEY = "homies-reduce-transparency-pref";

export type MotionPreference = "system" | "reduced";
export type TransparencyPreference = "system" | "reduced";

function parseTheme(raw: string | null | undefined): ThemeMode | null {
  if (raw === "light" || raw === "dark" || raw === "black" || raw === "glass") return raw;
  return null;
}

function parseRenderMode(raw: string | null | undefined): RenderMode | null {
  if (raw === "native" || raw === "standard") return raw;
  return null;
}

function readStoredTheme(): ThemeMode {
  const fromDom = parseTheme(document.documentElement.dataset.theme);
  if (fromDom) return fromDom;
  try {
    return parseTheme(window.localStorage.getItem(THEME_STORAGE_KEY)) ?? "dark";
  } catch {
    return "dark";
  }
}

function readStoredRenderMode(): RenderMode | null {
  const fromDom = parseRenderMode(document.documentElement.dataset.renderMode);
  if (fromDom) return fromDom;
  try {
    return parseRenderMode(window.localStorage.getItem(RENDER_MODE_STORAGE_KEY));
  } catch {
    return null;
  }
}

export type AppearanceMode = "light" | "dark";

function readSystemAppearance(): AppearanceMode {
  try {
    return window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
  } catch {
    return "dark";
  }
}

function readStoredMotionPreference(): MotionPreference {
  if (document.documentElement.dataset.reduceMotion === "true") return "reduced";
  try {
    return window.localStorage.getItem(MOTION_PREF_STORAGE_KEY) === "reduced"
      ? "reduced"
      : "system";
  } catch {
    return "system";
  }
}

function readStoredTransparencyPreference(): TransparencyPreference {
  try {
    return window.localStorage.getItem(REDUCE_TRANSPARENCY_STORAGE_KEY) === "reduced"
      ? "reduced"
      : "system";
  } catch {
    return "system";
  }
}

export function useThemeAndRenderMode(bridge: CoreBridge) {
  const [theme, setTheme] = useState<ThemeMode>(() => readStoredTheme());
  const [appearance, setAppearance] = useState<AppearanceMode>(() => readSystemAppearance());

  useEffect(() => {
    document.documentElement.dataset.appearance = appearance;
  }, [appearance]);

  useEffect(() => {
    let media: MediaQueryList;
    try {
      media = window.matchMedia("(prefers-color-scheme: light)");
    } catch {
      return;
    }
    const onChange = (event: MediaQueryListEvent) => {
      setAppearance(event.matches ? "light" : "dark");
    };
    setAppearance(media.matches ? "light" : "dark");
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, []);
  const [renderMode, setRenderMode] = useState<RenderMode>(
    () => readStoredRenderMode() ?? "standard",
  );
  const [motionPreference, setMotionPreference] = useState<MotionPreference>(() =>
    readStoredMotionPreference(),
  );
  const [transparencyPreference, setTransparencyPreference] = useState<TransparencyPreference>(() =>
    readStoredTransparencyPreference(),
  );
  const [supportsLiquidGlass, setSupportsLiquidGlass] = useState(false);
  const [glassEnv, setGlassEnv] = useState({ tint_amount: 0.35, reduce_transparency: false });
  const [isMacOs, setIsMacOs] = useState(
    () => document.documentElement.dataset.macosOverlay === "true",
  );

  useEffect(() => {
    let active = true;
    if (!bridge.getPlatformCapabilities) return;

    void bridge
      .getPlatformCapabilities()
      .then((caps) => {
        if (!active) return;
        document.documentElement.dataset.platform = caps.os;
        const mac = caps.os === "macos";
        setIsMacOs(mac);
        setSupportsLiquidGlass(mac && caps.supports_liquid_glass);
        if (mac && (isTauriEnvironment() || caps.supports_liquid_glass)) {
          document.documentElement.dataset.macosOverlay = "true";
        } else {
          delete document.documentElement.dataset.macosOverlay;
        }
        const storedTheme = parseTheme(window.localStorage.getItem(THEME_STORAGE_KEY));
        if (!storedTheme && caps.native_mode_default && mac && caps.supports_liquid_glass) {
          setTheme("glass");
          setRenderMode("native");
        } else {
          const stored = readStoredRenderMode();
          if (!stored) {
            setRenderMode(caps.native_mode_default && readStoredTheme() === "glass" ? "native" : "standard");
          }
        }
      })
      .catch(() => {
        // Non-Tauri or restricted environments remain in standard render mode.
      });

    return () => {
      active = false;
    };
  }, [bridge]);

  useEffect(() => {
    let active = true;
    if (!bridge.getGlassEnvironment) return;

    const refreshGlassEnv = () => {
      void bridge
        .getGlassEnvironment?.()
        .then((env) => {
          if (!active) return;
          setGlassEnv({
            tint_amount: env.tint_amount,
            reduce_transparency: env.reduce_transparency,
          });
          document.documentElement.style.setProperty(
            "--glass-tint-amount",
            String(env.tint_amount),
          );
        })
        .catch(() => {});
    };

    refreshGlassEnv();
    window.addEventListener("focus", refreshGlassEnv);
    return () => {
      active = false;
      window.removeEventListener("focus", refreshGlassEnv);
    };
  }, [bridge, theme]);

  useEffect(() => {
    const nextRenderMode: RenderMode =
      theme === "glass" && supportsLiquidGlass ? "native" : "standard";
    setRenderMode(nextRenderMode);
  }, [theme, supportsLiquidGlass]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // Restricted webview storage can ignore persistence.
    }
    void bridge.setWindowAppearance?.(theme).catch(() => {});
  }, [bridge, theme]);

  useEffect(() => {
    document.documentElement.dataset.renderMode = renderMode;
    try {
      window.localStorage.setItem(RENDER_MODE_STORAGE_KEY, renderMode);
    } catch {
      // Restricted webview storage can ignore persistence.
    }
  }, [renderMode]);

  useEffect(() => {
    if (motionPreference === "reduced") {
      document.documentElement.dataset.reduceMotion = "true";
    } else {
      delete document.documentElement.dataset.reduceMotion;
    }
    try {
      window.localStorage.setItem(MOTION_PREF_STORAGE_KEY, motionPreference);
    } catch {
      // Restricted webview storage can ignore persistence.
    }
  }, [motionPreference]);

  useEffect(() => {
    const effectiveReduced =
      transparencyPreference === "reduced" || glassEnv.reduce_transparency;
    document.documentElement.dataset.reduceTransparency = String(effectiveReduced);
    try {
      window.localStorage.setItem(REDUCE_TRANSPARENCY_STORAGE_KEY, transparencyPreference);
    } catch {
      // Restricted webview storage can ignore persistence.
    }
  }, [transparencyPreference, glassEnv.reduce_transparency]);

  const cycleTheme = useCallback(() => {
    setTheme((prev) => {
      if (prev === "light") return "dark";
      if (prev === "dark") return "black";
      if (prev === "black") return "glass";
      return "light";
    });
  }, []);

  const toggleRenderMode = useCallback(() => {
    if (!supportsLiquidGlass) {
      setRenderMode("standard");
      return;
    }
    setTheme((prev) => (prev === "glass" ? "dark" : "glass"));
  }, [supportsLiquidGlass]);

  return {
    theme,
    setTheme,
    cycleTheme,
    appearance,
    renderMode,
    setRenderMode,
    toggleRenderMode,
    motionPreference,
    setMotionPreference,
    transparencyPreference,
    setTransparencyPreference,
    osReduceTransparency: glassEnv.reduce_transparency,
    supportsLiquidGlass,
    isMacOs,
    glassEnvKey: `${glassEnv.tint_amount.toFixed(2)}:${String(
      transparencyPreference === "reduced" || glassEnv.reduce_transparency,
    )}`,
  };
}
