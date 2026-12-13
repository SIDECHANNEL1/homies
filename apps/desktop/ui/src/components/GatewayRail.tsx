import type { RenderMode, ThemeMode } from "../ipc/bridge";
import type { CoreCommand, FleetHealth, GatewayView, ScopeFilter } from "../types/core";
import { IconSettings } from "./ActionIcons";
import { HomiesMark } from "./HomiesMark";
import {
  IconBell,
  IconChats,
  IconGlass,
  IconLock,
  IconMoon,
  IconOled,
  IconPlus,
  IconServer,
  IconSun,
  IconUsers,
} from "./Icons";

interface GatewayRailProps {
  gateways: GatewayView[];
  scopeFilter: ScopeFilter;
  gatewayFilterId?: string | null;
  health: FleetHealth;
  theme: ThemeMode;
  renderMode: RenderMode;
  supportsLiquidGlass: boolean;
  onCycleTheme: () => void;
  onToggleRenderMode: () => void;
  onSelectScope: (scope: ScopeFilter) => void;
  onSelectGatewayFilter?: (gatewayId: string | null) => void;
  onOpenGateways: () => void;
  onOpenSettings?: () => void;
  settingsOpen?: boolean;
  onOpenNewGroup: () => void;
  onDispatch: (command: CoreCommand) => Promise<void>;
}

function themeLabel(theme: ThemeMode): string {
  if (theme === "light") return "Light";
  if (theme === "dark") return "Dark";
  if (theme === "glass") return "Liquid Glass";
  return "Black (OLED)";
}

export function GatewayRail({
  scopeFilter,
  health,
  theme,
  renderMode,
  supportsLiquidGlass,
  onCycleTheme,
  onToggleRenderMode,
  onSelectScope,
  onOpenGateways,
  onOpenSettings,
  settingsOpen = false,
  onOpenNewGroup,
  onDispatch,
}: GatewayRailProps) {
  const ThemeIcon =
    theme === "light"
      ? IconSun
      : theme === "dark"
        ? IconMoon
        : theme === "glass"
          ? IconGlass
          : IconOled;

  const primaryActive = scopeFilter === "dirty_box";
  // In the glass theme active indicators are dark insets, not glass islands.
  const registerActiveIslands = theme !== "glass";

  return (
    <aside
      className="pane-rail"
      aria-label="Gateways and Views"
      data-glass-island="rail"
      data-glass-layer="1"
      data-glass-variant="rail"
      data-glass-interactive="true"
    >
      {/* macOS traffic lights sit over this strip; the rail is the only island in its column. */}
      <div
        className="rail-drag-strip"
        data-window-drag-strip
        data-tauri-drag-region
        aria-hidden="true"
      />
      <div className="rail-group">
        <div className="rail-brand">
          <HomiesMark size={30} />
        </div>

        <button
          type="button"
          className={primaryActive ? "rail-tab-btn active" : "rail-tab-btn"}
          data-glass-island={registerActiveIslands && primaryActive ? "active-rail-tab" : undefined}
          data-glass-layer={registerActiveIslands && primaryActive ? "2" : undefined}
          data-glass-variant="pill"
          data-glass-interactive={registerActiveIslands && primaryActive ? "true" : undefined}
          aria-label="All chats"
          aria-pressed={primaryActive}
          title="All chats"
          data-tooltip="Chats"
          onClick={() => onSelectScope("dirty_box")}
        >
          <IconChats size={21} />
        </button>

        <button
          type="button"
          className={scopeFilter === "groups" ? "rail-tab-btn active" : "rail-tab-btn"}
          data-glass-island={registerActiveIslands && scopeFilter === "groups" ? "active-rail-tab" : undefined}
          data-glass-layer={registerActiveIslands && scopeFilter === "groups" ? "2" : undefined}
          data-glass-variant="pill"
          data-glass-interactive={registerActiveIslands && scopeFilter === "groups" ? "true" : undefined}
          aria-label="Multiplayer groups"
          aria-pressed={scopeFilter === "groups"}
          title="Multiplayer groups"
          data-tooltip="Groups"
          onClick={() => onSelectScope("groups")}
        >
          <IconUsers size={21} />
        </button>

        <button
          type="button"
          className={scopeFilter === "needs" ? "rail-tab-btn active" : "rail-tab-btn"}
          data-glass-island={registerActiveIslands && scopeFilter === "needs" ? "active-rail-tab" : undefined}
          data-glass-layer={registerActiveIslands && scopeFilter === "needs" ? "2" : undefined}
          data-glass-variant="pill"
          data-glass-interactive={registerActiveIslands && scopeFilter === "needs" ? "true" : undefined}
          aria-label={
            health.pending_waiting > 0
              ? `Needs attention (${health.pending_waiting})`
              : "Needs attention"
          }
          aria-pressed={scopeFilter === "needs"}
          title="Needs attention"
          data-tooltip={
            health.pending_waiting > 0
              ? `Needs (${health.pending_waiting})`
              : "Needs"
          }
          onClick={() => onSelectScope("needs")}
        >
          <IconBell size={21} />
          {health.pending_waiting > 0 && (
            <span className="rail-tab-badge" aria-hidden="true">
              {health.pending_waiting}
            </span>
          )}
        </button>

        <div className="rail-divider" role="separator" />

        <div className="rail-group" role="group" aria-label="Workspace Actions">
          <button
            type="button"
            className="rail-icon-btn"
            title="Manage Gateways & Links"
            data-tooltip="Gateways"
            aria-label="Manage Gateways"
            onClick={onOpenGateways}
          >
            <IconServer size={18} />
          </button>
          <button
            type="button"
            className="rail-icon-btn"
            title="New Multiplayer Group"
            data-tooltip="New Group"
            aria-label="New Multiplayer Group"
            onClick={onOpenNewGroup}
          >
            <IconPlus size={18} />
          </button>
        </div>
      </div>

      <div className="rail-group">
        <div className="rail-health-pill" title="Connected Gateways">
          <span>
            {health.connected_gateways}/{health.total_gateways}
          </span>
        </div>

        {supportsLiquidGlass && (
          <button
            type="button"
            className={theme === "glass" ? "rail-icon-btn active" : "rail-icon-btn"}
            data-glass-variant="pill"
            data-glass-interactive="true"
            title={
              theme === "glass" && renderMode === "native"
                ? "Liquid Glass Theme: Active"
                : "Switch to Liquid Glass Theme"
            }
            data-tooltip={
              theme === "glass" ? "Liquid Glass: On" : "Liquid Glass"
            }
            aria-label="Toggle Liquid Glass Theme"
            aria-pressed={theme === "glass"}
            onClick={onToggleRenderMode}
          >
            <IconGlass size={18} />
          </button>
        )}

        <button
          type="button"
          className="rail-icon-btn"
          title={`Theme: ${themeLabel(theme)} (click to cycle)`}
          data-tooltip={`Theme: ${themeLabel(theme)}`}
          aria-label={`Theme: ${themeLabel(theme)} (click to switch)`}
          onClick={onCycleTheme}
        >
          <ThemeIcon size={18} />
        </button>

        <button
          type="button"
          className={settingsOpen ? "rail-icon-btn active" : "rail-icon-btn"}
          title="Settings (⌘,)"
          data-tooltip="Settings"
          aria-label="Open Settings"
          aria-pressed={settingsOpen}
          onClick={onOpenSettings ?? onOpenGateways}
        >
          <IconSettings size={18} />
        </button>

        <button
          type="button"
          className="rail-icon-btn"
          title="Lock Homies"
          data-tooltip="Lock"
          aria-label="Lock Homies"
          onClick={() => void onDispatch({ command: "lock_app" })}
        >
          <IconLock size={18} />
        </button>
      </div>
    </aside>
  );
}
