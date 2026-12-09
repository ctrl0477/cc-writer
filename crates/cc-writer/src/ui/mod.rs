//! Zero-radius design system primitives, 4px spacing scale, and global theme/config accessors.
//!
//! All colors in `cc-writer` MUST flow through [`AppTheme`] and [`theme_color`].
//! All UI surfaces MUST maintain sharp 0px corners (`rounded_none`).
//! All text inside any bordered container MUST maintain at least [`MIN_BORDER_TEXT_INSET_PX`]
//! (`2px`) of clearance from every border edge.

use ccw_core::config::{AppConfig, AppPaths, AppState};
use ccw_core::theme::{RgbaColor, Theme};
use gpui::{
    Div, Font, FontFeatures, FontStyle, FontWeight, Global, Hsla, Pixels, Styled, Window, div, px,
    rgba,
};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Universal minimum clearance (in logical pixels) between text and any enclosing border edge.
/// Prefer `>= SPACE_1` (`4px`) on the 4px grid where space permits; never go below `2px`.
pub const MIN_BORDER_TEXT_INSET_PX: f32 = 2.0;

/// Strict 4px spacing & sizing scale.
#[allow(dead_code)]
pub const SPACE_1: f32 = 4.0;
#[allow(dead_code)]
pub const SPACE_2: f32 = 8.0;
#[allow(dead_code)]
pub const SPACE_3: f32 = 12.0;
#[allow(dead_code)]
pub const SPACE_4: f32 = 16.0;
#[allow(dead_code)]
pub const SPACE_5: f32 = 20.0;
#[allow(dead_code)]
pub const SPACE_6: f32 = 24.0;
#[allow(dead_code)]
pub const SPACE_8: f32 = 32.0;

#[allow(dead_code)]
pub fn space(px_val: f32) -> Pixels {
    px(px_val)
}

/// Convert a semantic [`RgbaColor`] theme token into a GPUI [`Hsla`] color.
pub fn theme_color(color: RgbaColor) -> Hsla {
    rgba(color.as_u32_rgba()).into()
}

/// Base container primitive guaranteed to have 0px border radius.
#[allow(dead_code)]
pub fn sharp_div() -> Div {
    div().rounded_none()
}

/// Resolved installed macOS font families for each weight/style combination so
/// GPUI never silently strips `FontWeight::BOLD` or `FontStyle::Italic` when a
/// configured family (such as uninstalled `"SF Mono"` or single-face `"Monaco"`)
/// lacks a matching face.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFontFamily {
    pub regular: String,
    pub bold: String,
    pub italic: String,
    pub bold_italic: String,
}

impl Default for ResolvedFontFamily {
    fn default() -> Self {
        Self {
            regular: "Menlo".to_string(),
            bold: "Menlo".to_string(),
            italic: "Menlo".to_string(),
            bold_italic: "Menlo".to_string(),
        }
    }
}

impl ResolvedFontFamily {
    /// Return the verified family name for the given weight and slant.
    pub fn family_for(&self, weight: FontWeight, style: FontStyle) -> &str {
        let is_bold = weight.0 >= FontWeight::SEMIBOLD.0;
        let is_italic = matches!(style, FontStyle::Italic | FontStyle::Oblique);
        match (is_bold, is_italic) {
            (true, true) => &self.bold_italic,
            (true, false) => &self.bold,
            (false, true) => &self.italic,
            (false, false) => &self.regular,
        }
    }
}

static INSTALLED_FONTS: OnceLock<Vec<String>> = OnceLock::new();
static RESOLVED_FONT_CACHE: OnceLock<Mutex<HashMap<(String, bool), ResolvedFontFamily>>> =
    OnceLock::new();

fn installed_fonts(window: &Window) -> &'static [String] {
    INSTALLED_FONTS
        .get_or_init(|| window.text_system().all_font_names())
        .as_slice()
}

fn find_installed_exact(names: &[String], candidate: &str) -> Option<String> {
    names
        .iter()
        .find(|n| n.eq_ignore_ascii_case(candidate))
        .cloned()
}

fn make_probe_font(family: &str, weight: FontWeight, style: FontStyle) -> Font {
    Font {
        family: family.to_string().into(),
        features: FontFeatures::default(),
        fallbacks: None,
        weight,
        style,
    }
}

/// Resolve a configured font family name to an installed macOS font family,
/// and verify distinct Bold / Italic / Bold-Italic faces via GPUI's `TextSystem`.
/// Cached per `(requested, is_mono)` so repeated calls are O(1).
pub fn resolve_font_family(requested: &str, is_mono: bool, window: &Window) -> ResolvedFontFamily {
    let key = (requested.trim().to_string(), is_mono);
    let cache = RESOLVED_FONT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }

    let names = installed_fonts(window);
    let lower = key.0.to_ascii_lowercase();
    let looks_mono = is_mono || lower.contains("mono") || lower.contains("courier");
    let looks_serif = lower.contains("new york")
        || lower.contains("georgia")
        || lower.contains("serif")
        || lower.contains("iowan")
        || lower.contains("palatino")
        || lower.contains("times");

    let fallback_candidates: &[&str] = if looks_mono {
        &["Menlo", "Courier New", "Helvetica Neue"]
    } else if looks_serif {
        &[
            "Georgia",
            "Iowan Old Style",
            "Times New Roman",
            "Helvetica Neue",
        ]
    } else {
        &["Helvetica Neue", "Arial", "Georgia", "Menlo"]
    };

    let regular = find_installed_exact(names, &key.0)
        .or_else(|| {
            fallback_candidates
                .iter()
                .find_map(|cand| find_installed_exact(names, cand))
        })
        .unwrap_or_else(|| "Menlo".to_string());

    let ts = window.text_system();
    let reg_id = ts.resolve_font(&make_probe_font(
        &regular,
        FontWeight::NORMAL,
        FontStyle::Normal,
    ));
    let bold_id = ts.resolve_font(&make_probe_font(
        &regular,
        FontWeight::BOLD,
        FontStyle::Normal,
    ));
    let italic_id = ts.resolve_font(&make_probe_font(
        &regular,
        FontWeight::NORMAL,
        FontStyle::Italic,
    ));
    let bi_id = ts.resolve_font(&make_probe_font(
        &regular,
        FontWeight::BOLD,
        FontStyle::Italic,
    ));

    let pick_fallback_with_variant = |weight: FontWeight, style: FontStyle| -> String {
        for &cand in fallback_candidates {
            if let Some(installed) = find_installed_exact(names, cand) {
                let c_reg = ts.resolve_font(&make_probe_font(
                    &installed,
                    FontWeight::NORMAL,
                    FontStyle::Normal,
                ));
                let c_var = ts.resolve_font(&make_probe_font(&installed, weight, style));
                if c_var != c_reg {
                    return installed;
                }
            }
        }
        regular.clone()
    };

    let bold = if bold_id != reg_id {
        regular.clone()
    } else {
        pick_fallback_with_variant(FontWeight::BOLD, FontStyle::Normal)
    };

    let italic = if italic_id != reg_id {
        regular.clone()
    } else {
        pick_fallback_with_variant(FontWeight::NORMAL, FontStyle::Italic)
    };

    let bold_italic = if bi_id != reg_id && bi_id != bold_id && bi_id != italic_id {
        regular.clone()
    } else {
        pick_fallback_with_variant(FontWeight::BOLD, FontStyle::Italic)
    };

    let resolved = ResolvedFontFamily {
        regular,
        bold,
        italic,
        bold_italic,
    };
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, resolved.clone());
    }
    resolved
}

/// Global active theme wrapper (keeps `ccw-core` completely free of `gpui`).
pub struct AppTheme(pub Theme);
impl Global for AppTheme {}

/// Global active application configuration wrapper.
pub struct AppConfigGlobal(pub AppConfig);
impl Global for AppConfigGlobal {}

/// Global persisted transient state wrapper.
pub struct AppStateGlobal(pub AppState);
impl Global for AppStateGlobal {}

/// Global application support paths wrapper.
pub struct AppPathsGlobal(pub AppPaths);
impl Global for AppPathsGlobal {}
