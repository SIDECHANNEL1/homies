import type {
  MotionPreference,
  TransparencyPreference,
} from "../../hooks/useThemeAndRenderMode";
import type { RenderMode, ThemeMode } from "../../ipc/bridge";

interface AppearanceSectionProps {
  theme: ThemeMode;
  renderMode: RenderMode;
  supportsLiquidGlass: boolean;
  motionPreference: MotionPreference;
  transparencyPreference: TransparencyPreference;
  osReduceTransparency?: boolean;
  searchQuery: string;
  onSelectTheme: (theme: ThemeMode) => void;
  onToggleRenderMode: () => void;
  onChangeMotionPreference: (pref: MotionPreference) => void;
  onChangeTransparencyPreference: (pref: TransparencyPreference) => void;
}

interface ThemeOption {
  id: ThemeMode;
  title: string;
  subtitle: string;
  keywords: string;
}

export function AppearanceSection({
  theme,
  renderMode,
  supportsLiquidGlass,
  motionPreference,
  transparencyPreference,
  osReduceTransparency = false,
  searchQuery,
  onSelectTheme,
  onToggleRenderMode,
  onChangeMotionPreference,
  onChangeTransparencyPreference,
}: AppearanceSectionProps) {
  const q = searchQuery.trim().toLowerCase();
  const matches = (text: string) => !q || text.toLowerCase().includes(q);

  const themes: ThemeOption[] = [
    {
      id: "dark",
      title: "Dark (Graphite)",
      subtitle: "Obsidian luminance steps",
      keywords: "dark graphite obsidian default theme",
    },
    {
      id: "light",
      title: "Light (Paper)",
      subtitle: "Tonal alabaster, zero glare",
      keywords: "light paper silver day theme",
    },
    {
      id: "black",
      title: "Black (OLED)",
      subtitle: "True #000000 canvas",
      keywords: "black oled pitch contrast theme",
    },
    {
      id: "glass",
      title: "Liquid Glass",
      subtitle: supportsLiquidGlass ? "Native macOS glass strata" : "Neutral translucent glass",
      keywords: "liquid glass translucent vibrancy native macos theme",
    },
  ];

  const showThemes = matches("theme appearance color dark light black oled liquid glass");
  const showSurfaces = matches(
    "surface compositing liquid glass transparency vibrancy blur render mode",
  );
  const showMotion = matches("motion animation reduced microinteractions transitions");

  return (
    <>
      {showThemes && (
        <section className="settings-group" aria-label="Theme">
          <div className="settings-group-header">
            <h3 className="settings-group-title">Theme</h3>
            <span className="meta-text">Zero pure-white glare across all palettes</span>
          </div>
          <div className="settings-card">
            <div className="settings-theme-grid" role="radiogroup" aria-label="Color theme">
              {themes.map((opt) => {
                const active = theme === opt.id;
                return (
                  <button
                    key={opt.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    className={active ? "settings-theme-card active" : "settings-theme-card"}
                    onClick={() => onSelectTheme(opt.id)}
                  >
                    <div className={`settings-theme-swatch ${opt.id}`} aria-hidden="true">
                      <span />
                      <div />
                    </div>
                    <div className="stack" style={{ gap: 2 }}>
                      <span className="settings-row-title">{opt.title}</span>
                      <span className="settings-field-hint">{opt.subtitle}</span>
                    </div>
                  </button>
                );
              })}
            </div>
          </div>
        </section>
      )}

      {showSurfaces && (
        <section className="settings-group" aria-label="Surfaces and Transparency">
          <div className="settings-group-header">
            <h3 className="settings-group-title">Surfaces & Transparency</h3>
          </div>
          <div className="settings-card">
            <div className="settings-row">
              <div className="settings-row-copy">
                <span className="settings-row-title">Surface Compositing</span>
                <span className="settings-row-desc">
                  {renderMode === "native"
                    ? "Hardware-backed uncolored Apple Liquid Glass strata active."
                    : supportsLiquidGlass
                      ? "Stepped achromatic surfaces active. Switch to Liquid Glass for native hardware strata."
                      : "Standard stepped luminance surfaces active on this runtime."}
                </span>
              </div>
              <div className="settings-row-control">
                <span className="status-tag">
                  {renderMode === "native" ? "NATIVE GLASS" : "STANDARD"}
                </span>
                {supportsLiquidGlass && (
                  <button type="button" className="btn" onClick={onToggleRenderMode}>
                    {theme === "glass" ? "Use Standard Dark" : "Enable Liquid Glass"}
                  </button>
                )}
              </div>
            </div>

            <div className="settings-row">
              <div className="settings-row-copy">
                <span className="settings-row-title">Reduce Transparency</span>
                <span className="settings-row-desc">
                  Replaces translucent header scrims with solid stepped chrome surfaces.
                  {osReduceTransparency ? " macOS Reduce Transparency is currently enabled." : ""}
                </span>
              </div>
              <div className="settings-row-control">
                <button
                  type="button"
                  role="switch"
                  aria-label="Reduce transparency"
                  aria-checked={transparencyPreference === "reduced"}
                  className="settings-switch"
                  onClick={() =>
                    onChangeTransparencyPreference(
                      transparencyPreference === "reduced" ? "system" : "reduced",
                    )
                  }
                >
                  <span className="settings-switch-thumb" />
                </button>
              </div>
            </div>
          </div>
        </section>
      )}

      {showMotion && (
        <section className="settings-group" aria-label="Motion">
          <div className="settings-group-header">
            <h3 className="settings-group-title">Motion & Microinteractions</h3>
          </div>
          <div className="settings-card">
            <div className="settings-row">
              <div className="settings-row-copy">
                <span className="settings-row-title">Reduce Motion</span>
                <span className="settings-row-desc">
                  Minimizes spring transitions, surface float-ins, and ambient activity animations.
                  System prefers-reduced-motion is always honored automatically.
                </span>
              </div>
              <div className="settings-row-control">
                <button
                  type="button"
                  role="switch"
                  aria-label="Reduce motion"
                  aria-checked={motionPreference === "reduced"}
                  className="settings-switch"
                  onClick={() =>
                    onChangeMotionPreference(
                      motionPreference === "reduced" ? "system" : "reduced",
                    )
                  }
                >
                  <span className="settings-switch-thumb" />
                </button>
              </div>
            </div>
          </div>
        </section>
      )}

      {!showThemes && !showSurfaces && !showMotion && (
        <div className="settings-notice">
          <span>No Appearance settings match &ldquo;{searchQuery.trim()}&rdquo;.</span>
        </div>
      )}
    </>
  );
}
