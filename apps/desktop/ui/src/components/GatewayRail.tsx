import { useMemo } from "react";
import type { RenderMode, ThemeMode } from "../ipc/bridge";
import type { CoreCommand, FleetHealth, GatewayView, ScopeFilter } from "../types/core";
import { resolveProfileAvatar } from "../utils/avatars";
import { dedupeGateways } from "../utils/gateways";
import { Avatar } from "./Avatar";
import { HomiesMark } from "./HomiesMark";
import {
  IconBell,
  IconChats,
  IconFolder,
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
  gatewayFilterId: string | null;
  health: FleetHealth;
  theme: ThemeMode;
  renderMode: RenderMode;
  supportsLiquidGlass: boolean;
  onCycleTheme: () => void;
  onToggleRenderMode: () => void;
  onSelectScope: (scope: ScopeFilter) => void;
  onSelectGatewayFilter: (gatewayId: string | null) => void;
  onOpenGateways: () => void;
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
  gateways,
  scopeFilter,
  gatewayFilterId,
  health,
  theme,
  renderMode,
  supportsLiquidGlass,
  onCycleTheme,
  onToggleRenderMode,
  onSelectScope,
  onSelectGatewayFilter,
  onOpenGateways,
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

  const railGateways = useMemo(() => dedupeGateways(gateways), [gateways]);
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
          className={scopeFilter === "all" ? "rail-tab-btn active" : "rail-tab-btn"}
          data-glass-island={registerActiveIslands && scopeFilter === "all" ? "active-rail-tab" : undefined}
          data-glass-layer={registerActiveIslands && scopeFilter === "all" ? "2" : undefined}
          data-glass-variant="pill"
          data-glass-interactive={registerActiveIslands && scopeFilter === "all" ? "true" : undefined}
          aria-label="All conversations"
          aria-pressed={scopeFilter === "all"}
          title="All conversations"
          data-tooltip="All"
          onClick={() => onSelectScope("all")}
        >
          <IconFolder size={21} />
        </button>

        <button
          type="button"
          className={scopeFilter === "direct" ? "rail-tab-btn active" : "rail-tab-btn"}
          data-glass-island={registerActiveIslands && scopeFilter === "direct" ? "active-rail-tab" : undefined}
          data-glass-layer={registerActiveIslands && scopeFilter === "direct" ? "2" : undefined}
          data-glass-variant="pill"
          data-glass-interactive={registerActiveIslands && scopeFilter === "direct" ? "true" : undefined}
          aria-label="Direct chats"
          aria-pressed={scopeFilter === "direct"}
          title="Direct chats"
          data-tooltip="Chats"
          onClick={() => onSelectScope("direct")}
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

        <div className="rail-group" role="group" aria-label="Gateway Filters">
          {railGateways.map((gw) => {
            const active = gatewayFilterId === gw.gateway_id;
            const barClass = gw.last_error
              ? "health-bar-seg error"
              : gw.connected
                ? "health-bar-seg"
                : "health-bar-seg warn";
            return (
              <button
                key={gw.gateway_id}
                type="button"
                className={active ? "rail-gw-btn active" : "rail-gw-btn"}
                data-glass-island={registerActiveIslands && active ? "active-gw-tab" : undefined}
                data-glass-layer={registerActiveIslands && active ? "2" : undefined}
                data-glass-variant="pill"
                data-glass-interactive={registerActiveIslands && active ? "true" : undefined}
                title={`${gw.display_name} (${gw.connected ? "LIVE" : "OFFLINE"})`}
                data-tooltip={`${gw.display_name} · ${gw.connected ? "LIVE" : "OFFLINE"}`}
                aria-label={`Filter by ${gw.display_name}`}
                aria-pressed={active}
                onClick={() => onSelectGatewayFilter(active ? null : gw.gateway_id)}
              >
                <Avatar
                  src={resolveProfileAvatar(gateways, gw.gateway_id, "default")}
                  name={gw.display_name}
                  seed={gw.gateway_id}
                  size="sm"
                  ariaLabel={`${gw.display_name} avatar`}
                />
                <span className={barClass} aria-hidden="true" />
              </button>
            );
          })}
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
