//! Pure macOS Liquid Glass geometry, preference, and uncolored layer style helpers.

use serde::{Deserialize, Serialize};

fn default_layer() -> u8 {
    1
}

/// Logical DOM bounding rectangle for a single Liquid Glass UI island.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GlassIslandRect {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub radius: f64,
    pub variant: String,
    pub interactive: bool,
    #[serde(default = "default_layer")]
    pub layer: u8,
}

/// Platform rendering capabilities reported to the frontend shell.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PlatformCapabilities {
    pub os: String,
    pub supports_liquid_glass: bool,
    pub native_mode_default: bool,
}

/// Live macOS 27 Liquid Glass and accessibility environment preferences.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GlassEnvironment {
    pub tint_amount: f64,
    pub reduce_transparency: bool,
    pub supports_liquid_glass: bool,
}

/// Converts a top-left CSS logical rectangle into a bottom-left AppKit `NSRect`.
pub fn dom_rect_to_appkit_rect(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    container_height: f64,
) -> (f64, f64, f64, f64) {
    let clamped_w = width.max(0.0);
    let clamped_h = height.max(0.0);
    let clamped_x = x.max(0.0);
    let flipped_y = (container_height - y - clamped_h).max(0.0);
    (clamped_x, flipped_y, clamped_w, clamped_h)
}

/// Selects between Apple's native `Clear` and `Regular` Liquid Glass styles per layer.
///
/// Zero custom tint colors are ever applied; depth across Layer 0 (window bed),
/// Layer 1 (primary islands), Layer 2 (nested selection/bubbles/composer), and
/// Layer 3 (popovers/modals) comes strictly from Apple's compositor materials.
///
/// Layer 1 islands stay `Regular` except the ones that host the traffic lights: the `rail`
/// island (main window) and the `window-controls` capsule of the detached call window.
/// Everything at layer 2 and above always stays `Regular` so the composer, bubbles, rows and
/// popovers share the same material as the primary panes instead of turning nearly clear.
pub fn prefers_clear_glass_style(
    variant: &str,
    layer: u8,
    tint_amount: f64,
    reduce_transparency: bool,
) -> bool {
    if reduce_transparency {
        return false;
    }
    let t = tint_amount.clamp(0.0, 1.0);
    match layer {
        0 => t < 0.15,
        1 => t < 0.25 && matches!(variant, "window-controls" | "rail"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{dom_rect_to_appkit_rect, prefers_clear_glass_style, GlassIslandRect};

    #[test]
    fn converts_top_left_dom_rect_to_bottom_left_appkit_rect() {
        let (x, y, w, h) = dom_rect_to_appkit_rect(12.0, 40.0, 300.0, 760.0, 820.0);
        assert_eq!((x, y, w, h), (12.0, 20.0, 300.0, 760.0));
    }

    #[test]
    fn clamps_negative_coordinates_and_dimensions() {
        let (x, y, w, h) = dom_rect_to_appkit_rect(-4.0, 800.0, -10.0, 50.0, 820.0);
        assert_eq!((x, y, w, h), (0.0, 0.0, 0.0, 50.0));
    }

    #[test]
    fn glass_layer_defaults_to_one_when_omitted() {
        let raw = r#"{"id":"rail","x":8,"y":8,"width":74,"height":804,"radius":16,"variant":"rail","interactive":true}"#;
        let parsed: GlassIslandRect = serde_json::from_str(raw).expect("valid json");
        assert_eq!(parsed.layer, 1);
    }

    #[test]
    fn clear_glass_style_scales_by_layer_and_reduce_transparency() {
        assert!(prefers_clear_glass_style("window", 0, 0.0, false));
        assert!(!prefers_clear_glass_style("window", 0, 0.4, false));
        assert!(!prefers_clear_glass_style("sidebar", 1, 0.0, false));
        assert!(!prefers_clear_glass_style("composer", 2, 0.3, false));
        assert!(!prefers_clear_glass_style("composer", 2, 0.0, false));
        assert!(!prefers_clear_glass_style("composer", 2, 0.0, true));
        for layer in [2, 3] {
            for variant in ["composer", "bubble", "row", "popover"] {
                assert!(!prefers_clear_glass_style(variant, layer, 0.0, false));
                assert!(!prefers_clear_glass_style(variant, layer, 0.4, false));
            }
        }
    }

    #[test]
    fn rail_island_hosting_traffic_lights_renders_clear_at_layer_one() {
        assert!(prefers_clear_glass_style("rail", 1, 0.0, false));
        assert!(prefers_clear_glass_style("rail", 1, 0.2, false));
        assert!(!prefers_clear_glass_style("rail", 1, 0.25, false));
        assert!(!prefers_clear_glass_style("rail", 1, 0.0, true));
        for regular in ["sidebar", "stage", "console"] {
            assert!(!prefers_clear_glass_style(regular, 1, 0.0, false));
        }
    }

    #[test]
    fn call_window_controls_capsule_keeps_clear_style() {
        assert!(prefers_clear_glass_style("window-controls", 1, 0.0, false));
        assert!(!prefers_clear_glass_style("window-controls", 1, 0.0, true));
    }
}
