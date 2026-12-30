import type {
  AppStateSnapshot,
  CoreCommand,
  CoreEvent,
  IdentityFileId,
  IdentityFileReadResult,
  IdentityFileWriteResult,
} from "../types/core";
import { MockCoreBridge } from "./mockBridge";

export type ThemeMode = "light" | "dark" | "black" | "glass";
export type RenderMode = "native" | "standard";

export interface GlassIslandRect {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  radius: number;
  variant: string;
  interactive: boolean;
  layer: number;
}

export interface PlatformCapabilities {
  os: string;
  supports_liquid_glass: boolean;
  native_mode_default: boolean;
}

export interface GlassEnvironment {
  tint_amount: number;
  reduce_transparency: boolean;
  supports_liquid_glass: boolean;
}

export interface CoreBridge {
  getSnapshot(): Promise<AppStateSnapshot>;
  dispatch(command: CoreCommand): Promise<void>;
  resolveSessionCreate?(intentId: string): Promise<string | null>;
  subscribe(listener: (event: CoreEvent) => void): () => void;
  readIdentityFile?(
    gatewayId: string,
    profile: string,
    file: IdentityFileId,
  ): Promise<IdentityFileReadResult>;
  writeIdentityFile?(
    gatewayId: string,
    profile: string,
    file: IdentityFileId,
    content: string,
  ): Promise<IdentityFileWriteResult>;
  openChatWindow?(conversationId: string, title: string): Promise<string>;
  openCallWindow?(conversationId: string, title: string): Promise<string>;
  setWindowAlwaysOnTop?(alwaysOnTop: boolean): Promise<void>;
  focusMainWindow?(): Promise<void>;
  getPlatformCapabilities?(): Promise<PlatformCapabilities>;
  getGlassEnvironment?(): Promise<GlassEnvironment>;
  setWindowAppearance?(theme: ThemeMode): Promise<void>;
  syncGlassIslands?(
    islands: GlassIslandRect[],
    theme: ThemeMode,
    nativeMode: boolean,
  ): Promise<void>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriEnvironment(): boolean {
  return typeof window !== "undefined" && typeof window.__TAURI_INTERNALS__ !== "undefined";
}

class TauriCoreBridge implements CoreBridge {
  async getSnapshot(): Promise<AppStateSnapshot> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<AppStateSnapshot>("homies_snapshot");
  }

  async dispatch(command: CoreCommand): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke<void>("homies_dispatch", { command });
  }

  async resolveSessionCreate(intentId: string): Promise<string | null> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<string | null>("homies_resolve_session_create", { intentId });
  }

  async readIdentityFile(
    gatewayId: string,
    profile: string,
    file: IdentityFileId,
  ): Promise<IdentityFileReadResult> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<IdentityFileReadResult>("homies_read_identity_file", {
      gatewayId,
      profile,
      file,
    });
  }

  async writeIdentityFile(
    gatewayId: string,
    profile: string,
    file: IdentityFileId,
    content: string,
  ): Promise<IdentityFileWriteResult> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<IdentityFileWriteResult>("homies_write_identity_file", {
      gatewayId,
      profile,
      file,
      content,
    });
  }

  async openChatWindow(conversationId: string, title: string): Promise<string> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<string>("homies_open_chat_window", { conversationId, title });
  }

  async openCallWindow(conversationId: string, title: string): Promise<string> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<string>("homies_open_call_window", { conversationId, title });
  }

  async setWindowAlwaysOnTop(alwaysOnTop: boolean): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke<void>("homies_set_window_always_on_top", { alwaysOnTop });
  }

  async focusMainWindow(): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke<void>("homies_focus_main_window");
  }

  async getPlatformCapabilities(): Promise<PlatformCapabilities> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<PlatformCapabilities>("homies_platform_capabilities");
  }

  async getGlassEnvironment(): Promise<GlassEnvironment> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<GlassEnvironment>("homies_glass_environment");
  }

  async setWindowAppearance(theme: ThemeMode): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke<void>("homies_set_appearance", { theme });
  }

  async syncGlassIslands(
    islands: GlassIslandRect[],
    theme: ThemeMode,
    nativeMode: boolean,
  ): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke<void>("homies_sync_glass_islands", {
      islands,
      theme,
      nativeMode,
    });
  }

  subscribe(listener: (event: CoreEvent) => void): () => void {
    let active = true;
    let unlistenFn: (() => void) | null = null;

    void import("@tauri-apps/api/event").then(async ({ listen }) => {
      const unlisten = await listen<CoreEvent>("homies://event", (ev) => {
        if (active && ev.payload) {
          listener(ev.payload);
        }
      });
      if (!active) {
        unlisten();
      } else {
        unlistenFn = unlisten;
      }
    });

    return () => {
      active = false;
      if (unlistenFn) {
        unlistenFn();
      }
    };
  }
}

class BrowserPreviewBridge extends MockCoreBridge {
  async getPlatformCapabilities(): Promise<PlatformCapabilities> {
    const platform = navigator.platform;
    const os = platform.startsWith("Win") ? "windows" : platform.startsWith("Mac") ? "macos" : "linux";
    return { os, supports_liquid_glass: false, native_mode_default: false };
  }
}

export function createCoreBridge(): CoreBridge {
  if (isTauriEnvironment()) {
    return new TauriCoreBridge();
  }
  return new BrowserPreviewBridge();
}

export { MockCoreBridge };
