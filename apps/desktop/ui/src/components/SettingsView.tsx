import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useModalDismiss } from "../hooks/useModalDismiss";
import type {
  MotionPreference,
  TransparencyPreference,
} from "../hooks/useThemeAndRenderMode";
import type { RenderMode, ThemeMode } from "../ipc/bridge";
import { useImeGuard } from "../state/useImeGuard";
import type {
  CoreCommand,
  GatewaySaveOutcome,
  GatewayTestResult,
  GatewayView,
  SettingsSection,
} from "../types/core";
import { IconClose, IconSearch, IconServer, IconShield, IconSun } from "./Icons";
import { AppearanceSection } from "./settings/AppearanceSection";
import { GatewaysSection } from "./settings/GatewaysSection";
import { SecuritySection } from "./settings/SecuritySection";

export interface SettingsViewProps {
  open: boolean;
  section: SettingsSection;
  onSelectSection: (section: SettingsSection) => void;
  gateways: GatewayView[];
  theme: ThemeMode;
  renderMode: RenderMode;
  supportsLiquidGlass: boolean;
  motionPreference: MotionPreference;
  transparencyPreference: TransparencyPreference;
  osReduceTransparency?: boolean;
  lastGatewayTest: GatewayTestResult | null;
  lastGatewaySave: GatewaySaveOutcome | null;
  onClearGatewayTest: () => void;
  onClearGatewaySave: () => void;
  onSelectTheme: (theme: ThemeMode) => void;
  onToggleRenderMode: () => void;
  onChangeMotionPreference: (pref: MotionPreference) => void;
  onChangeTransparencyPreference: (pref: TransparencyPreference) => void;
  onClose: () => void;
  onDispatchLocal: (command: CoreCommand) => Promise<void>;
}

const APPEARANCE_KEYWORDS = [
  "theme",
  "dark",
  "light",
  "black",
  "oled",
  "glass",
  "liquid",
  "transparency",
  "motion",
  "animation",
  "appearance",
  "surface",
];

const SECURITY_KEYWORDS = ["lock", "passcode", "security", "keystore", "keychain", "vault"];

export function SettingsView({
  open,
  section,
  onSelectSection,
  gateways,
  theme,
  renderMode,
  supportsLiquidGlass,
  motionPreference,
  transparencyPreference,
  osReduceTransparency,
  lastGatewayTest,
  lastGatewaySave,
  onClearGatewayTest,
  onClearGatewaySave,
  onSelectTheme,
  onToggleRenderMode,
  onChangeMotionPreference,
  onChangeTransparencyPreference,
  onClose,
  onDispatchLocal,
}: SettingsViewProps) {
  const [searchQuery, setSearchQuery] = useState("");
  const [confirmRemoveId, setConfirmRemoveId] = useState<string | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const navRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const ime = useImeGuard();
  const dismiss = useModalDismiss(open, onClose);

  useEffect(() => {
    if (!open) {
      setSearchQuery("");
      setConfirmRemoveId(null);
      return;
    }
    // Move initial keyboard focus into the Settings surface without stealing active typing.
    const raf = requestAnimationFrame(() => {
      searchInputRef.current?.focus();
    });
    return () => cancelAnimationFrame(raf);
  }, [open]);

  const connectedCount = useMemo(
    () => gateways.filter((g) => g.connected).length,
    [gateways],
  );

  const navItems = useMemo(
    () => [
      {
        id: "gateways" as const,
        label: "Gateways",
        subtitle: "Hermes fleet endpoints, authentication, and Multiplayer pairing",
        badge: `${connectedCount}/${gateways.length}`,
        icon: <IconServer size={15} />,
      },
      {
        id: "appearance" as const,
        label: "Appearance",
        subtitle: "Achromatic themes, Liquid Glass compositing, and motion",
        badge: undefined,
        icon: <IconSun size={15} />,
      },
      {
        id: "security" as const,
        label: "Security",
        subtitle: "Workspace lock, passcode protection, and keystore isolation",
        badge: undefined,
        icon: <IconShield size={15} />,
      },
    ],
    [connectedCount, gateways.length],
  );

  // Auto-switch category when the search query clearly targets another section.
  useEffect(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return;
    const gwMatch =
      "gateways endpoints links cloudflare conduit".includes(q) ||
      gateways.some(
        (g) =>
          g.display_name.toLowerCase().includes(q) ||
          g.gateway_id.toLowerCase().includes(q) ||
          g.base_http_url.toLowerCase().includes(q),
      );
    const appMatch = APPEARANCE_KEYWORDS.some((kw) => kw.includes(q) || q.includes(kw));
    const secMatch = SECURITY_KEYWORDS.some((kw) => kw.includes(q) || q.includes(kw));

    if (section === "gateways" && !gwMatch) {
      if (appMatch) onSelectSection("appearance");
      else if (secMatch) onSelectSection("security");
    } else if (section === "appearance" && !appMatch) {
      if (gwMatch) onSelectSection("gateways");
      else if (secMatch) onSelectSection("security");
    } else if (section === "security" && !secMatch) {
      if (gwMatch) onSelectSection("gateways");
      else if (appMatch) onSelectSection("appearance");
    }
  }, [searchQuery, gateways, section, onSelectSection]);

  if (!open) return null;

  const activeNav = navItems.find((n) => n.id === section) ?? navItems[0];

  const handleDialogKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (ime.isImeKeyEvent(e)) return;
    const mod = e.metaKey || e.ctrlKey;

    if (mod && e.key.toLowerCase() === "f") {
      e.preventDefault();
      e.stopPropagation();
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
      return;
    }

    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      if (confirmRemoveId !== null) {
        setConfirmRemoveId(null);
        return;
      }
      if (searchQuery && document.activeElement === searchInputRef.current) {
        setSearchQuery("");
        return;
      }
      onClose();
    }
  };

  const handleNavKeyDown = (e: KeyboardEvent<HTMLButtonElement>, idx: number) => {
    if (e.key === "ArrowDown" || e.key === "ArrowRight") {
      e.preventDefault();
      const next = (idx + 1) % navItems.length;
      onSelectSection(navItems[next].id);
      navRefs.current[next]?.focus();
    } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
      e.preventDefault();
      const prev = (idx - 1 + navItems.length) % navItems.length;
      onSelectSection(navItems[prev].id);
      navRefs.current[prev]?.focus();
    }
  };

  return (
    <div
      className="settings-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Settings"
      onKeyDown={handleDialogKeyDown}
      onMouseDown={dismiss.onBackdropMouseDown}
      onClick={dismiss.onBackdropClick}
    >
      <div
        className="settings-window"
        data-glass-island="settings-view"
        data-glass-layer="3"
        data-glass-variant="overlay"
      >
        <aside className="settings-sidebar" aria-label="Settings navigation">
          <div className="settings-sidebar-top">
            <h2 className="settings-window-title">Settings</h2>
            <span className="settings-kbd-hint" aria-hidden="true">
              ⌘,
            </span>
          </div>

          <div className="settings-search-box">
            <IconSearch size={14} className="settings-search-icon" />
            <input
              ref={searchInputRef}
              aria-label="Search settings"
              className="settings-search-input"
              placeholder="Search settings..."
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              {...ime.compositionProps}
            />
            {searchQuery && (
              <button
                type="button"
                className="settings-search-clear"
                aria-label="Clear settings search"
                onClick={() => {
                  setSearchQuery("");
                  searchInputRef.current?.focus();
                }}
              >
                <IconClose size={12} />
              </button>
            )}
          </div>

          <div className="settings-nav-list" role="tablist" aria-label="Settings sections">
            {navItems.map((item, idx) => {
              const active = item.id === section;
              return (
                <button
                  key={item.id}
                  ref={(el) => {
                    navRefs.current[idx] = el;
                  }}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  className={active ? "settings-nav-item active" : "settings-nav-item"}
                  data-glass-island={active ? "settings-active-tab" : undefined}
                  data-glass-layer={active ? "2" : undefined}
                  onKeyDown={(e) => handleNavKeyDown(e, idx)}
                  onClick={() => onSelectSection(item.id)}
                >
                  <span className="settings-nav-label">
                    {item.icon}
                    <span>{item.label}</span>
                  </span>
                  {item.badge && <span className="settings-nav-count">{item.badge}</span>}
                </button>
              );
            })}
          </div>

          <div className="settings-sidebar-footer">
            <span>Esc to close</span>
            <span>⌘F Search</span>
          </div>
        </aside>

        <div className="settings-main">
          <header className="settings-header">
            <div className="settings-header-titles">
              <h2 className="pane-title">{activeNav.label}</h2>
              <span className="meta-text">{activeNav.subtitle}</span>
            </div>
            <button
              type="button"
              className="icon-btn"
              aria-label="Close settings"
              onClick={onClose}
            >
              <IconClose size={15} />
            </button>
          </header>

          <div className="settings-content" role="tabpanel" aria-label={`${activeNav.label} settings`}>
            {section === "gateways" && (
              <GatewaysSection
                gateways={gateways}
                searchQuery={searchQuery}
                confirmRemoveId={confirmRemoveId}
                lastGatewayTest={lastGatewayTest}
                lastGatewaySave={lastGatewaySave}
                onSetConfirmRemoveId={setConfirmRemoveId}
                onClearGatewayTest={onClearGatewayTest}
                onClearGatewaySave={onClearGatewaySave}
                onDispatchLocal={onDispatchLocal}
              />
            )}
            {section === "appearance" && (
              <AppearanceSection
                theme={theme}
                renderMode={renderMode}
                supportsLiquidGlass={supportsLiquidGlass}
                motionPreference={motionPreference}
                transparencyPreference={transparencyPreference}
                osReduceTransparency={osReduceTransparency}
                searchQuery={searchQuery}
                onSelectTheme={onSelectTheme}
                onToggleRenderMode={onToggleRenderMode}
                onChangeMotionPreference={onChangeMotionPreference}
                onChangeTransparencyPreference={onChangeTransparencyPreference}
              />
            )}
            {section === "security" && (
              <SecuritySection
                searchQuery={searchQuery}
                onCloseSettings={onClose}
                onDispatchLocal={onDispatchLocal}
              />
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
