//! Application configuration (`config.toml`) and transient workspace state (`state.toml`).
//!
//! Stored in `~/Library/Application Support/CC Writer/` on macOS.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unable to locate macOS Application Support directory")]
    MissingAppSupportDir,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("failed to serialize TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FocusDimmingMode {
    #[default]
    Off,
    Sentence,
    Paragraph,
}

impl FocusDimmingMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Sentence, Self::Paragraph];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Sentence => "Sentence",
            Self::Paragraph => "Paragraph",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EnglishDialect {
    #[default]
    American,
    British,
    Canadian,
    Australian,
}

impl EnglishDialect {
    pub const ALL: [Self; 4] = [
        Self::American,
        Self::British,
        Self::Canadian,
        Self::Australian,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::American => "American (US)",
            Self::British => "British (UK)",
            Self::Canadian => "Canadian (CA)",
            Self::Australian => "Australian (AU)",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::American => "US",
            Self::British => "UK",
            Self::Canadian => "CA",
            Self::Australian => "AU",
        }
    }
}

/// How the Library orders folders, subfolders, and notes at every level.
///
/// Folders always sort before notes and images at the same level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LibrarySortOrder {
    /// Most recently opened first, falling back to alphabetical for untouched entries.
    #[default]
    RecentlyOpened,
    /// Case-insensitive A → Z by display name.
    Alphabetical,
    /// Case-insensitive Z → A by display name.
    AlphabeticalDescending,
}

impl LibrarySortOrder {
    pub const ALL: [Self; 3] = [
        Self::RecentlyOpened,
        Self::Alphabetical,
        Self::AlphabeticalDescending,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::RecentlyOpened => "Recently Opened",
            Self::Alphabetical => "Alphabetical (A–Z)",
            Self::AlphabeticalDescending => "Alphabetical (Z–A)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LibraryConfig {
    /// Sort order applied to folders, subfolders, and notes across the Library tree.
    pub sort_order: LibrarySortOrder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    /// Debounce delay in milliseconds before auto-saving edits.
    pub auto_save_debounce_ms: u64,
    /// Vertical anchor for typewriter scrolling (0.0 = top, 1.0 = bottom). Default: 0.42.
    pub typewriter_offset: f32,
    /// Whether typewriter scrolling is enabled.
    pub typewriter_scrolling: bool,
    /// Focus dimming mode (off, sentence, paragraph).
    pub focus_dimming: FocusDimmingMode,
    /// When true, `j`/`k` move by visual (wrapped) line and `gj`/`gk` by logical line.
    pub visual_line_motions: bool,
    /// Maximum prose column width in pixels.
    pub line_width_px: f32,
    /// Transient bottom overlay hide delay in milliseconds after mode changes (0 = sticky until dismissed/replaced).
    pub mode_overlay_hide_ms: u64,
    /// Whether Vim mode transitions briefly show the transient bottom overlay.
    pub show_mode_change_overlay: bool,
    /// Words-per-minute used for estimated reading time.
    pub reading_wpm: u32,
    /// When true, non-active lines render formatted Markdown (hiding raw syntax markers,
    /// rendering GFM tables, framed code blocks, checkboxes, and collapsed frontmatter)
    /// while active/selected lines reveal raw styled Markdown.
    pub render_markdown: bool,
    /// Single-character Normal-mode hotkey to toggle Markdown checklists (`- [ ]` <-> `- [x]`).
    /// Set to `""` to disable. Default: `"m"`.
    pub checklist_toggle_key: String,
    /// When true (Vim `clipboard=unnamedplus`), yanking/deleting/pasting with the unnamed
    /// register (`y`, `d`, `c`, `x`, `p`, `P`) syncs natively with the macOS pasteboard
    /// (and clipboard managers such as Alfred). Default: `true`.
    pub sync_system_clipboard: bool,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            auto_save_debounce_ms: 1000,
            typewriter_offset: 0.42,
            typewriter_scrolling: true,
            focus_dimming: FocusDimmingMode::Off,
            visual_line_motions: true,
            line_width_px: 720.0,
            mode_overlay_hide_ms: 1500,
            show_mode_change_overlay: true,
            reading_wpm: 225,
            render_markdown: false,
            checklist_toggle_key: "m".to_string(),
            sync_system_clipboard: true,
        }
    }
}

impl EditorConfig {
    /// Returns the configured Normal-mode checklist toggle character, if valid and enabled.
    /// Digits (`0`–`9`) and control characters are rejected so Vim counts and control keys remain intact.
    pub fn checklist_toggle_char(&self) -> Option<char> {
        let mut chars = self.checklist_toggle_key.chars();
        let ch = chars.next()?;
        if chars.next().is_none() && !ch.is_control() && !ch.is_ascii_digit() {
            Some(ch)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme_name: String,
    pub font_family: String,
    pub mono_font_family: String,
    pub font_size_px: f32,
    pub line_height: f32,
    pub heading_scale: f32,
    /// Global corner radius (logical px) for every GUI surface. `0` keeps sharp corners.
    /// Read through [`AppearanceConfig::effective_corner_radius`], which clamps it.
    pub corner_radius: f32,
}

/// Largest supported global corner radius, in logical pixels.
pub const CORNER_RADIUS_MAX_PX: f32 = 16.0;

impl AppearanceConfig {
    /// The configured corner radius clamped to `0..=CORNER_RADIUS_MAX_PX`.
    /// Negative and non-finite values resolve to `0` (sharp corners).
    pub fn effective_corner_radius(&self) -> f32 {
        let r = self.corner_radius;
        if !r.is_finite() || r <= 0.0 {
            0.0
        } else {
            r.min(CORNER_RADIUS_MAX_PX)
        }
    }

    /// The radius after one Settings stepper click: snap the effective radius to a whole
    /// pixel, move by `delta_px`, and clamp to `0..=CORNER_RADIUS_MAX_PX`.
    pub fn stepped_corner_radius(&self, delta_px: f32) -> f32 {
        (self.effective_corner_radius().round() + delta_px).clamp(0.0, CORNER_RADIUS_MAX_PX)
    }
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme_name: "One Dark".to_string(),
            font_family: "Menlo".to_string(),
            mono_font_family: "Menlo".to_string(),
            font_size_px: 16.0,
            line_height: 1.65,
            heading_scale: 1.15,
            corner_radius: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProofingConfig {
    pub enabled: bool,
    pub inline_underlines: bool,
    /// Show an inline hover popover with suggestions and ignore/dictionary actions when hovering over underlined words.
    pub hover_popover: bool,
    /// Press Option (Alt) while the text cursor is on a proofing issue to open the inline quick-fix menu.
    #[serde(alias = "alt_hover_popover")]
    pub alt_cursor_popover: bool,
    pub debounce_ms: u64,
    pub dialect: EnglishDialect,
    pub enabled_rules: Vec<String>,
    pub disabled_rules: Vec<String>,
}

impl Default for ProofingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            inline_underlines: true,
            hover_popover: true,
            alt_cursor_popover: true,
            debounce_ms: 400,
            dialect: EnglishDialect::American,
            enabled_rules: Vec::new(),
            disabled_rules: Vec::new(),
        }
    }
}

impl ProofingConfig {
    /// Resolve whether a Harper rule is effectively enabled given its curated default.
    pub fn is_rule_enabled(&self, rule: &str, default_enabled: bool) -> bool {
        if self.disabled_rules.iter().any(|r| r == rule) {
            return false;
        }
        if self.enabled_rules.iter().any(|r| r == rule) {
            return true;
        }
        default_enabled
    }

    /// Update rule overrides cleanly so rules matching their default are not stored redundantly.
    pub fn set_rule_enabled(&mut self, rule: &str, enabled: bool, default_enabled: bool) {
        self.enabled_rules.retain(|r| r != rule);
        self.disabled_rules.retain(|r| r != rule);
        if enabled != default_enabled {
            if enabled {
                self.enabled_rules.push(rule.to_string());
                self.enabled_rules.sort();
            } else {
                self.disabled_rules.push(rule.to_string());
                self.disabled_rules.sort();
            }
        }
    }

    /// Clear all per-rule overrides back to Harper curated defaults.
    pub fn reset_rules(&mut self) {
        self.enabled_rules.clear();
        self.disabled_rules.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub editor: EditorConfig,
    pub appearance: AppearanceConfig,
    pub proofing: ProofingConfig,
    pub library: LibraryConfig,
    pub default_vault: Option<String>,
    pub vaults: Vec<VaultEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub active_vault: Option<String>,
    pub last_open_file: Option<PathBuf>,
    pub left_pane_width_px: f32,
    pub right_pane_width_px: f32,
    pub window_width_px: f32,
    pub window_height_px: f32,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            active_vault: None,
            last_open_file: None,
            left_pane_width_px: crate::vault::DEFAULT_PANE_WIDTH_PX,
            right_pane_width_px: crate::vault::DEFAULT_PANE_WIDTH_PX,
            window_width_px: 1120.0,
            window_height_px: 760.0,
        }
    }
}

/// Standard paths under `~/Library/Application Support/CC Writer/`.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
}

impl AppPaths {
    pub fn default_macos() -> Result<Self, ConfigError> {
        let base = dirs::data_dir().ok_or(ConfigError::MissingAppSupportDir)?;
        Ok(Self {
            root: base.join("CC Writer"),
        })
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.toml")
    }

    pub fn global_dictionary_file(&self) -> PathBuf {
        self.root.join("dictionary.txt")
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.root.join("themes")
    }

    /// Preferred starting directory for file export dialogs (macOS Desktop → Home → themes dir).
    pub fn default_export_dir(&self) -> PathBuf {
        dirs::desktop_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| self.themes_dir())
    }

    pub fn load_config(&self) -> Result<AppConfig, ConfigError> {
        load_toml_or_default(&self.config_file())
    }

    pub fn save_config(&self, config: &AppConfig) -> Result<(), ConfigError> {
        save_toml(&self.config_file(), config)
    }

    pub fn load_state(&self) -> Result<AppState, ConfigError> {
        let mut state: AppState = load_toml_or_default(&self.state_file())?;
        // Upgrade untouched legacy balanced default (280px) to the current balanced default (320px)
        // while preserving any custom user-resized pane widths.
        let legacy = crate::vault::LEGACY_DEFAULT_PANE_WIDTH_PX;
        if (state.left_pane_width_px - legacy).abs() < f32::EPSILON
            && (state.right_pane_width_px - legacy).abs() < f32::EPSILON
        {
            state.left_pane_width_px = crate::vault::DEFAULT_PANE_WIDTH_PX;
            state.right_pane_width_px = crate::vault::DEFAULT_PANE_WIDTH_PX;
        }
        Ok(state)
    }

    pub fn save_state(&self, state: &AppState) -> Result<(), ConfigError> {
        save_toml(&self.state_file(), state)
    }

    /// Load the active theme specified by `config.appearance.theme_name`,
    /// falling back gracefully to the built-in One Dark theme if missing.
    pub fn load_active_theme(&self, config: &AppConfig) -> crate::theme::Theme {
        crate::theme::Theme::load_by_name(&self.themes_dir(), &config.appearance.theme_name)
            .unwrap_or_else(|_| crate::theme::Theme::one_dark())
    }
}

fn load_toml_or_default<T>(path: &Path) -> Result<T, ConfigError>
where
    T: for<'de> Deserialize<'de> + Default,
{
    if !path.exists() {
        return Ok(T::default());
    }
    let content = fs::read_to_string(path)?;
    Ok(toml::from_str(&content)?)
}

fn save_toml<T: Serialize>(path: &Path, value: &T) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let content = toml::to_string_pretty(value)?;
    fs::write(path, content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_and_state_round_trip() {
        let config = AppConfig::default();
        let toml_str = toml::to_string_pretty(&config).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(config, parsed);

        let state = AppState::default();
        assert_eq!(state.left_pane_width_px, state.right_pane_width_px);
        let state_str = toml::to_string_pretty(&state).unwrap();
        let parsed_state: AppState = toml::from_str(&state_str).unwrap();
        assert_eq!(state, parsed_state);
    }

    #[test]
    fn corner_radius_defaults_to_zero_and_clamps() {
        let mut a = AppearanceConfig::default();
        assert_eq!(a.corner_radius, 0.0);
        assert_eq!(a.effective_corner_radius(), 0.0);

        for (raw, expected) in [
            (4.5, 4.5),
            (16.0, 16.0),
            (40.0, CORNER_RADIUS_MAX_PX),
            (-3.0, 0.0),
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NEG_INFINITY, 0.0),
        ] {
            a.corner_radius = raw;
            assert_eq!(a.effective_corner_radius(), expected, "raw = {raw}");
        }
    }

    #[test]
    fn corner_radius_stepper_snaps_steps_and_clamps() {
        let mut a = AppearanceConfig::default();
        assert_eq!(a.stepped_corner_radius(1.0), 1.0);
        assert_eq!(a.stepped_corner_radius(-1.0), 0.0);

        a.corner_radius = CORNER_RADIUS_MAX_PX;
        assert_eq!(a.stepped_corner_radius(1.0), CORNER_RADIUS_MAX_PX);
        assert_eq!(a.stepped_corner_radius(-1.0), 15.0);

        a.corner_radius = 4.4;
        assert_eq!(a.stepped_corner_radius(1.0), 5.0);
        a.corner_radius = 40.0;
        assert_eq!(a.stepped_corner_radius(-1.0), 15.0);
    }

    #[test]
    fn legacy_config_without_corner_radius_loads_square() {
        let legacy: AppConfig = toml::from_str("[appearance]\nfont_size_px = 18.0\n").unwrap();
        assert_eq!(legacy.appearance.font_size_px, 18.0);
        assert_eq!(legacy.appearance.corner_radius, 0.0);
        assert_eq!(legacy.appearance.effective_corner_radius(), 0.0);
    }

    #[test]
    fn corner_radius_round_trips_under_appearance() {
        let mut cfg = AppConfig::default();
        cfg.appearance.corner_radius = 6.0;
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        let section = toml_str
            .split("[appearance]")
            .nth(1)
            .and_then(|rest| rest.split("\n[").next())
            .unwrap();
        assert!(section.contains("corner_radius = 6.0"), "{toml_str}");
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.appearance.corner_radius, 6.0);
    }

    #[test]
    fn app_paths_persist_and_reload_config_and_state() {
        let root = std::env::temp_dir().join(format!("ccw_cfg_test_{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(&root);

        // Missing files return clean defaults.
        assert_eq!(paths.load_config().unwrap(), AppConfig::default());
        assert_eq!(paths.load_state().unwrap(), AppState::default());

        let mut cfg = AppConfig::default();
        cfg.editor.line_width_px = 680.0;
        cfg.appearance.font_size_px = 18.0;
        paths.save_config(&cfg).unwrap();
        assert_eq!(paths.load_config().unwrap(), cfg);

        let st = AppState {
            left_pane_width_px: 312.0,
            ..Default::default()
        };
        paths.save_state(&st).unwrap();
        assert_eq!(paths.load_state().unwrap(), st);

        assert_eq!(paths.load_active_theme(&cfg).name, "One Dark");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn proofing_rule_overrides_handle_default_on_and_default_off() {
        let mut p = ProofingConfig::default();
        assert!(p.is_rule_enabled("SpellCheck", true));
        assert!(!p.is_rule_enabled("OptionalStyle", false));

        // Disabling a default-on rule records it in disabled_rules.
        p.set_rule_enabled("SpellCheck", false, true);
        assert!(!p.is_rule_enabled("SpellCheck", true));
        assert_eq!(p.disabled_rules, vec!["SpellCheck".to_string()]);
        assert!(p.enabled_rules.is_empty());

        // Re-enabling back to default removes the override cleanly.
        p.set_rule_enabled("SpellCheck", true, true);
        assert!(p.is_rule_enabled("SpellCheck", true));
        assert!(p.disabled_rules.is_empty());

        // Enabling a default-off rule records it in enabled_rules.
        p.set_rule_enabled("OptionalStyle", true, false);
        assert!(p.is_rule_enabled("OptionalStyle", false));
        assert_eq!(p.enabled_rules, vec!["OptionalStyle".to_string()]);

        p.reset_rules();
        assert!(p.enabled_rules.is_empty());
        assert!(p.disabled_rules.is_empty());
        assert!(!p.is_rule_enabled("OptionalStyle", false));
    }

    #[test]
    fn checklist_toggle_key_defaults_validation_and_round_trip() {
        let mut cfg = EditorConfig::default();
        assert_eq!(cfg.checklist_toggle_key, "m");
        assert_eq!(cfg.checklist_toggle_char(), Some('m'));

        cfg.checklist_toggle_key = " ".to_string();
        assert_eq!(cfg.checklist_toggle_char(), Some(' '));

        cfg.checklist_toggle_key = "".to_string();
        assert_eq!(cfg.checklist_toggle_char(), None);

        cfg.checklist_toggle_key = "3".to_string();
        assert_eq!(cfg.checklist_toggle_char(), None);

        cfg.checklist_toggle_key = "ab".to_string();
        assert_eq!(cfg.checklist_toggle_char(), None);

        cfg.checklist_toggle_key = "\n".to_string();
        assert_eq!(cfg.checklist_toggle_char(), None);

        // Empty string persists cleanly as disabled through TOML.
        let mut app = AppConfig::default();
        app.editor.checklist_toggle_key = "".to_string();
        let toml_str = toml::to_string_pretty(&app).unwrap();
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.editor.checklist_toggle_key, "");
        assert_eq!(parsed.editor.checklist_toggle_char(), None);
    }

    #[test]
    fn library_sort_order_defaults_and_round_trips() {
        // Configs written before the Library setting existed load with recency sorting.
        let legacy: AppConfig = toml::from_str("[editor]\nreading_wpm = 200\n").unwrap();
        assert_eq!(legacy.library.sort_order, LibrarySortOrder::RecentlyOpened);

        let mut cfg = AppConfig::default();
        cfg.library.sort_order = LibrarySortOrder::AlphabeticalDescending;
        let toml_str = toml::to_string_pretty(&cfg).unwrap();
        assert!(toml_str.contains("[library]"));
        assert!(toml_str.contains("sort_order = \"alphabetical_descending\""));
        let parsed: AppConfig = toml::from_str(&toml_str).unwrap();
        assert_eq!(
            parsed.library.sort_order,
            LibrarySortOrder::AlphabeticalDescending
        );
    }

    #[test]
    fn default_pane_widths_balanced_and_migrate_legacy_280() {
        let def = AppState::default();
        assert_eq!(def.left_pane_width_px, 320.0);
        assert_eq!(def.right_pane_width_px, 320.0);

        let root =
            std::env::temp_dir().join(format!("ccw_pane_width_test_{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(&root);

        // Legacy untouched default (280/280) upgrades to balanced 320/320.
        let legacy = AppState {
            left_pane_width_px: 280.0,
            right_pane_width_px: 280.0,
            ..AppState::default()
        };
        paths.save_state(&legacy).unwrap();
        let loaded = paths.load_state().unwrap();
        assert_eq!(loaded.left_pane_width_px, 320.0);
        assert_eq!(loaded.right_pane_width_px, 320.0);

        // Custom user-resized widths are preserved verbatim.
        let custom = AppState {
            left_pane_width_px: 304.0,
            right_pane_width_px: 280.0,
            ..AppState::default()
        };
        paths.save_state(&custom).unwrap();
        let loaded_custom = paths.load_state().unwrap();
        assert_eq!(loaded_custom.left_pane_width_px, 304.0);
        assert_eq!(loaded_custom.right_pane_width_px, 280.0);

        let _ = fs::remove_dir_all(&root);
    }
}
