import "@fontsource-variable/inter";
import "@fontsource/ibm-plex-sans-jp/400.css";
import "@fontsource/ibm-plex-sans-jp/500.css";
import "@fontsource/ibm-plex-sans-jp/700.css";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { isTauriEnvironment } from "./ipc/bridge";
import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/layout.css";
import "./styles/rail.css";
import "./styles/controls.css";
import "./styles/sidebar.css";
import "./styles/components.css";
import "./styles/messages.css";
import "./styles/composer.css";
import "./styles/panels.css";
import "./styles/media.css";
import "./styles/surfaces.css";
import "./styles/failure_cards.css";
import "./styles/calls_activity.css";
import "./styles/identity.css";
import "./styles/call_window.css";
import "./styles/effects.css";
import "./styles/typing.css";
import "./styles/settings.css";
import "./styles/settings_gateways.css";
import "./styles/tokens_windows.css";

try {
  document.documentElement.dataset.appearance = window.matchMedia(
    "(prefers-color-scheme: light)",
  ).matches
    ? "light"
    : "dark";
} catch {
  document.documentElement.dataset.appearance = "dark";
}

try {
  const storedTheme = window.localStorage.getItem("homies-theme");
  document.documentElement.dataset.theme =
    storedTheme === "light" ||
    storedTheme === "dark" ||
    storedTheme === "black" ||
    storedTheme === "glass"
      ? storedTheme
      : "dark";

  const storedRenderMode = window.localStorage.getItem("homies-render-mode");
  if (storedRenderMode === "native" || storedRenderMode === "standard") {
    document.documentElement.dataset.renderMode = storedRenderMode;
  } else {
    document.documentElement.dataset.renderMode =
      document.documentElement.dataset.theme === "glass" && isTauriEnvironment()
        ? "native"
        : "standard";
  }

  if (window.localStorage.getItem("homies-motion-pref") === "reduced") {
    document.documentElement.dataset.reduceMotion = "true";
  }
  if (window.localStorage.getItem("homies-reduce-transparency-pref") === "reduced") {
    document.documentElement.dataset.reduceTransparency = "true";
  }
} catch {
  document.documentElement.dataset.theme = "dark";
  document.documentElement.dataset.renderMode = "standard";
}

if (isTauriEnvironment()) {
  document.documentElement.dataset.nativeVibrancy = "true";
  if (navigator.platform.toLowerCase().includes("mac")) {
    document.documentElement.dataset.macosOverlay = "true";
  }
}

const container = document.getElementById("root");
if (container) {
  createRoot(container).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
