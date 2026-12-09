//! Unified Settings view & Theme Studio (`Cmd+,`, macOS menubar Settings…, `:settings`).
//!
//! Sharp 0px corners, 4px spacing grid, 100% driven by semantic [`Theme`] tokens,
//! with virtualized lists (`uniform_list`), zero render-path disk I/O, lazy font/rule
//! loading, and instant live updates persisted to TOML across all open windows.

mod appearance_tab;
mod general_tab;
mod proofing_tab;
mod vaults_tab;

use crate::ui::{
    AppConfigGlobal, AppPathsGlobal, AppTheme, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_8,
    sharp_div, theme_color,
};
use crate::vault_store::{AppVaultStore, VaultStoreEvent};
use ccw_core::proof::{
    ProofRuleInfo, append_dictionary_word, cached_harper_rules, load_dictionary_words,
    remove_dictionary_word, try_cached_harper_rules,
};
use ccw_core::theme::{RgbaColor, Theme, ThemeTokenCategory, ThemeTokenId};
use gpui::{
    AnyElement, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    MouseButton, PathPromptOptions, ScrollHandle, SharedString, Styled, UniformListScrollHandle,
    Window, prelude::*, px,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

static SYSTEM_FONTS_CACHE: OnceLock<Vec<String>> = OnceLock::new();

/// The four top-level Settings sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    General,
    Appearance,
    Proofing,
    Vaults,
}

impl SettingsTab {
    pub const ALL: [Self; 4] = [
        Self::General,
        Self::Appearance,
        Self::Proofing,
        Self::Vaults,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General & Editor",
            Self::Appearance => "Appearance",
            Self::Proofing => "Proofing",
            Self::Vaults => "Vaults",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Appearance => 1,
            Self::Proofing => 2,
            Self::Vaults => 3,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::General => Self::Appearance,
            Self::Appearance => Self::Proofing,
            Self::Proofing => Self::Vaults,
            Self::Vaults => Self::General,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::General => Self::Vaults,
            Self::Appearance => Self::General,
            Self::Proofing => Self::Appearance,
            Self::Vaults => Self::Proofing,
        }
    }
}

/// Events emitted by [`SettingsModal`] to its hosting [`crate::editor::EditorView`].
#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Dismiss,
    /// Configuration, theme, or custom dictionaries changed; sync all open windows.
    SyncAllWindows {
        reproof: bool,
        restats: bool,
        realign_typewriter: bool,
    },
}

/// Which inline text input inside Settings currently owns keyboard typing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ActiveTextField {
    FontSearch { mono: bool },
    NewThemeName { duplicate_active: bool },
    TokenHex(ThemeTokenId),
    RuleSearch,
    GlobalDictWord,
    VaultDictWord,
    NewVaultName,
    ChecklistToggleKey,
}

#[derive(Debug, Clone)]
pub(super) struct SettingsNotice {
    pub text: String,
    pub is_error: bool,
}

pub struct SettingsModal {
    pub(super) focus_handle: FocusHandle,
    pub(super) active_tab: SettingsTab,
    // Per-tab scroll handles (virtualized UniformListScrollHandle for long lists)
    pub(super) general_scroll: ScrollHandle,
    pub(super) appearance_scroll: ScrollHandle,
    pub(super) proofing_scroll: ScrollHandle,
    pub(super) vaults_scroll: ScrollHandle,
    pub(super) font_picker_scroll: UniformListScrollHandle,
    pub(super) rules_scroll: UniformListScrollHandle,
    pub(super) global_dict_scroll: UniformListScrollHandle,
    pub(super) vault_dict_scroll: UniformListScrollHandle,
    // Active text input tracking
    pub(super) active_field: Option<ActiveTextField>,
    // Appearance & Theme Studio state (all disk metadata cached off render path)
    pub(super) available_themes: Vec<String>,
    pub(super) active_theme_has_disk_file: bool,
    pub(super) system_fonts: &'static [String],
    pub(super) filtered_font_indices: Vec<usize>,
    pub(super) open_font_picker: Option<bool>, // Some(false) = prose, Some(true) = mono
    pub(super) font_search: String,
    pub(super) new_theme_name: String,
    pub(super) active_token_category: ThemeTokenCategory,
    pub(super) selected_token: ThemeTokenId,
    pub(super) token_hex_input: String,
    pub(super) confirm_delete_theme: Option<String>,
    // Proofing tab state (Harper catalog warmed off UI thread & cached in OnceLock)
    pub(super) harper_rules: &'static [ProofRuleInfo],
    pub(super) rules_loading: bool,
    pub(super) filtered_rule_indices: Vec<usize>,
    pub(super) rule_search: String,
    pub(super) global_dict_words: Vec<String>,
    pub(super) vault_dict_words: Vec<String>,
    pub(super) global_dict_input: String,
    pub(super) vault_dict_input: String,
    // Vaults tab state (disk existence cached off render path)
    pub(super) vault_exists: HashMap<PathBuf, bool>,
    pub(super) creating_vault: bool,
    pub(super) new_vault_name: String,
    pub(super) confirm_remove_vault: Option<String>,
    // Feedback toast inside modal footer
    pub(super) notice: Option<SettingsNotice>,
}

impl EventEmitter<SettingsEvent> for SettingsModal {}

impl SettingsModal {
    pub fn new(initial_tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);

        let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
        let active_theme_name = cx.global::<AppTheme>().0.name.clone();
        let available_themes = Theme::list_available(&themes_dir);
        let active_theme_has_disk_file = Theme::has_custom_file(&themes_dir, &active_theme_name);

        let initial_token = ThemeTokenId::SurfaceCanvas;
        let initial_hex = cx.global::<AppTheme>().0.token(initial_token).to_hex();

        let global_dict_path = cx.global::<AppPathsGlobal>().0.global_dictionary_file();
        let global_dict_words = load_dictionary_words(&global_dict_path);
        let vault_dict_words = Self::read_active_vault_dictionary(cx);

        let system_fonts: &'static [String] =
            SYSTEM_FONTS_CACHE.get().map(Vec::as_slice).unwrap_or(&[]);
        let filtered_font_indices: Vec<usize> = (0..system_fonts.len()).collect();

        let vault_exists = Self::compute_vault_exists(cx);

        // Keep Vaults & vault dictionary in sync if VaultStore updates externally.
        let store = cx.global::<AppVaultStore>().0.clone();
        cx.subscribe(&store, |this, _store, event, cx| {
            if matches!(event, VaultStoreEvent::VaultSwitched) {
                this.reload_dictionaries(cx);
                this.refresh_vault_exists(cx);
                cx.notify();
            }
        })
        .detach();

        let (harper_rules, rules_loading, filtered_rule_indices) =
            if let Some(cached) = try_cached_harper_rules() {
                (cached, false, (0..cached.len()).collect())
            } else {
                (&[][..], true, Vec::new())
            };

        // Warm Harper's rule catalog on a background thread if not cached yet so opening Settings never blocks.
        let modal = Self {
            focus_handle,
            active_tab: initial_tab,
            general_scroll: ScrollHandle::new(),
            appearance_scroll: ScrollHandle::new(),
            proofing_scroll: ScrollHandle::new(),
            vaults_scroll: ScrollHandle::new(),
            font_picker_scroll: UniformListScrollHandle::new(),
            rules_scroll: UniformListScrollHandle::new(),
            global_dict_scroll: UniformListScrollHandle::new(),
            vault_dict_scroll: UniformListScrollHandle::new(),
            active_field: None,
            available_themes,
            active_theme_has_disk_file,
            system_fonts,
            filtered_font_indices,
            open_font_picker: None,
            font_search: String::new(),
            new_theme_name: String::new(),
            active_token_category: ThemeTokenCategory::Surfaces,
            selected_token: initial_token,
            token_hex_input: initial_hex,
            confirm_delete_theme: None,
            harper_rules,
            rules_loading,
            filtered_rule_indices,
            rule_search: String::new(),
            global_dict_words,
            vault_dict_words,
            global_dict_input: String::new(),
            vault_dict_input: String::new(),
            vault_exists,
            creating_vault: false,
            new_vault_name: String::new(),
            confirm_remove_vault: None,
            notice: None,
        };

        if modal.rules_loading {
            cx.spawn(async move |this, cx| {
                let rules = cx
                    .background_executor()
                    .spawn(async move { cached_harper_rules() })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.harper_rules = rules;
                    view.rules_loading = false;
                    view.rebuild_filtered_rules();
                    cx.notify();
                });
            })
            .detach();
        }

        modal
    }

    pub fn set_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        self.active_field = None;
        self.open_font_picker = None;
        self.confirm_delete_theme = None;
        self.confirm_remove_vault = None;
        cx.notify();
    }

    pub(super) fn ensure_system_fonts_loaded(&mut self, window: &Window) {
        if !self.system_fonts.is_empty() {
            return;
        }
        let fonts = SYSTEM_FONTS_CACHE.get_or_init(|| {
            let mut names = window.text_system().all_font_names();
            names.sort_by_key(|f| f.to_ascii_lowercase());
            names.dedup();
            names
        });
        self.system_fonts = fonts.as_slice();
        self.rebuild_filtered_fonts();
    }

    pub(super) fn rebuild_filtered_fonts(&mut self) {
        let needle = self.font_search.trim().to_ascii_lowercase();
        self.filtered_font_indices.clear();
        for (idx, font) in self.system_fonts.iter().enumerate() {
            if needle.is_empty() || font.to_ascii_lowercase().contains(&needle) {
                self.filtered_font_indices.push(idx);
            }
        }
    }

    pub(super) fn rebuild_filtered_rules(&mut self) {
        let query = self.rule_search.trim().to_ascii_lowercase();
        self.filtered_rule_indices.clear();
        for (idx, rule) in self.harper_rules.iter().enumerate() {
            if query.is_empty()
                || rule.name.to_ascii_lowercase().contains(&query)
                || rule.description.to_ascii_lowercase().contains(&query)
            {
                self.filtered_rule_indices.push(idx);
            }
        }
    }

    fn compute_vault_exists(cx: &Context<Self>) -> HashMap<PathBuf, bool> {
        cx.global::<AppConfigGlobal>()
            .0
            .vaults
            .iter()
            .map(|v| (v.path.clone(), v.path.is_dir()))
            .collect()
    }

    pub(super) fn refresh_vault_exists(&mut self, cx: &Context<Self>) {
        self.vault_exists = Self::compute_vault_exists(cx);
    }

    pub(super) fn set_info(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.notice = Some(SettingsNotice {
            text: msg.into(),
            is_error: false,
        });
        cx.notify();
    }

    pub(super) fn set_error(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.notice = Some(SettingsNotice {
            text: msg.into(),
            is_error: true,
        });
        cx.notify();
    }

    pub(super) fn persist_config_and_sync(
        &mut self,
        reproof: bool,
        restats: bool,
        realign_typewriter: bool,
        cx: &mut Context<Self>,
    ) {
        let cfg = cx.global::<AppConfigGlobal>().0.clone();
        if let Err(err) = cx.global::<AppPathsGlobal>().0.save_config(&cfg) {
            self.set_error(format!("Failed to save config: {err}"), cx);
            return;
        }
        cx.emit(SettingsEvent::SyncAllWindows {
            reproof,
            restats,
            realign_typewriter,
        });
        cx.notify();
    }

    pub(super) fn refresh_theme_list(&mut self, cx: &Context<Self>) {
        let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
        let active_name = &cx.global::<AppTheme>().0.name;
        self.available_themes = Theme::list_available(&themes_dir);
        self.active_theme_has_disk_file = Theme::has_custom_file(&themes_dir, active_name);
    }

    pub(super) fn select_token(&mut self, token: ThemeTokenId, cx: &mut Context<Self>) {
        self.selected_token = token;
        self.active_token_category = token.category();
        self.token_hex_input = cx.global::<AppTheme>().0.token(token).to_hex();
        cx.notify();
    }

    pub(super) fn apply_active_theme_token(
        &mut self,
        token: ThemeTokenId,
        color: RgbaColor,
        cx: &mut Context<Self>,
    ) {
        let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
        cx.global_mut::<AppTheme>().0.set_token(token, color);
        let theme_snapshot = cx.global::<AppTheme>().0.clone();
        if let Err(err) = theme_snapshot.save_to_dir(&themes_dir) {
            self.set_error(format!("Save theme failed: {err}"), cx);
            return;
        }
        self.selected_token = token;
        self.token_hex_input = color.to_hex();
        self.active_theme_has_disk_file = true;
        cx.emit(SettingsEvent::SyncAllWindows {
            reproof: false,
            restats: false,
            realign_typewriter: false,
        });
        cx.notify();
    }

    pub(super) fn activate_theme_by_name(&mut self, name: &str, cx: &mut Context<Self>) {
        let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
        match Theme::load_by_name(&themes_dir, name) {
            Ok(loaded) => {
                let loaded_name = loaded.name.clone();
                self.token_hex_input = loaded.token(self.selected_token).to_hex();
                cx.global_mut::<AppTheme>().0 = loaded;
                cx.global_mut::<AppConfigGlobal>().0.appearance.theme_name = loaded_name.clone();
                self.confirm_delete_theme = None;
                self.refresh_theme_list(cx);
                self.persist_config_and_sync(false, false, false, cx);
                self.set_info(format!("Theme: {loaded_name}"), cx);
            }
            Err(err) => {
                self.set_error(format!("Load theme failed: {err}"), cx);
            }
        }
    }

    pub(super) fn commit_new_or_duplicate_theme(
        &mut self,
        duplicate_active: bool,
        cx: &mut Context<Self>,
    ) {
        let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
        let desired = self.new_theme_name.trim().to_string();
        let base = if duplicate_active {
            cx.global::<AppTheme>().0.clone()
        } else {
            Theme::one_dark()
        };
        let res = if duplicate_active {
            Theme::duplicate_in_dir(
                &themes_dir,
                &base,
                if desired.is_empty() {
                    None
                } else {
                    Some(desired.as_str())
                },
            )
        } else {
            let name = if desired.is_empty() {
                "Custom Theme"
            } else {
                desired.as_str()
            };
            Theme::create_in_dir(&themes_dir, name, &base)
        };

        match res {
            Ok((created, _path)) => {
                let created_name = created.name.clone();
                self.new_theme_name.clear();
                self.active_field = None;
                self.token_hex_input = created.token(self.selected_token).to_hex();
                cx.global_mut::<AppTheme>().0 = created;
                cx.global_mut::<AppConfigGlobal>().0.appearance.theme_name = created_name.clone();
                self.refresh_theme_list(cx);
                self.persist_config_and_sync(false, false, false, cx);
                self.set_info(format!("Created theme '{created_name}'"), cx);
            }
            Err(err) => {
                self.set_error(format!("Theme creation failed: {err}"), cx);
            }
        }
    }

    pub(super) fn prompt_import_theme(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Theme (.toml)".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(src_path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |modal, cx| {
                    let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
                    match Theme::import_from_path(&themes_dir, &src_path) {
                        Ok((imported, _dest)) => {
                            let name = imported.name.clone();
                            modal.token_hex_input = imported.token(modal.selected_token).to_hex();
                            cx.global_mut::<AppTheme>().0 = imported;
                            cx.global_mut::<AppConfigGlobal>().0.appearance.theme_name =
                                name.clone();
                            modal.refresh_theme_list(cx);
                            modal.persist_config_and_sync(false, false, false, cx);
                            modal.set_info(format!("Imported theme '{name}'"), cx);
                        }
                        Err(err) => {
                            modal.set_error(format!("Import failed: {err}"), cx);
                        }
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn prompt_export_theme(&mut self, cx: &mut Context<Self>) {
        let theme = cx.global::<AppTheme>().0.clone();
        let suggested = format!("{}.toml", Theme::slug_for_name(&theme.name));
        let start_dir = cx.global::<AppPathsGlobal>().0.default_export_dir();
        let receiver = cx.prompt_for_new_path(&start_dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut dest))) = receiver.await {
                if dest.extension().is_none() {
                    dest.set_extension("toml");
                }
                let _ = this.update(cx, |modal, cx| match theme.export_to_path(&dest) {
                    Ok(()) => {
                        let fname = dest
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("theme.toml");
                        modal.set_info(format!("Exported '{fname}'"), cx);
                    }
                    Err(err) => {
                        modal.set_error(format!("Export failed: {err}"), cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn delete_or_reset_active_theme(&mut self, cx: &mut Context<Self>) {
        let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
        let active_name = cx.global::<AppTheme>().0.name.clone();
        let is_builtin = Theme::is_builtin_name(&active_name);

        match Theme::delete_from_dir(&themes_dir, &active_name) {
            Ok(_) => {
                self.confirm_delete_theme = None;
                let fallback = if is_builtin {
                    Theme::builtin_by_name(&active_name).unwrap_or_else(Theme::one_dark)
                } else {
                    Theme::load_by_name(&themes_dir, "One Dark")
                        .unwrap_or_else(|_| Theme::one_dark())
                };
                let fallback_name = fallback.name.clone();
                self.token_hex_input = fallback.token(self.selected_token).to_hex();
                cx.global_mut::<AppTheme>().0 = fallback;
                cx.global_mut::<AppConfigGlobal>().0.appearance.theme_name = fallback_name.clone();
                self.refresh_theme_list(cx);
                self.persist_config_and_sync(false, false, false, cx);
                if is_builtin {
                    self.set_info(format!("Reset {fallback_name} to built-in defaults"), cx);
                } else {
                    self.set_info(format!("Deleted theme '{active_name}'"), cx);
                }
            }
            Err(err) => {
                self.set_error(format!("Theme delete failed: {err}"), cx);
            }
        }
    }

    fn read_active_vault_dictionary(cx: &Context<Self>) -> Vec<String> {
        cx.global::<AppVaultStore>()
            .0
            .read(cx)
            .vault()
            .map(|v| load_dictionary_words(&v.dictionary_path()))
            .unwrap_or_default()
    }

    pub(super) fn reload_dictionaries(&mut self, cx: &Context<Self>) {
        let global_path = cx.global::<AppPathsGlobal>().0.global_dictionary_file();
        self.global_dict_words = load_dictionary_words(&global_path);
        self.vault_dict_words = Self::read_active_vault_dictionary(cx);
    }

    pub(super) fn add_dictionary_entry(&mut self, is_vault: bool, cx: &mut Context<Self>) {
        let word = if is_vault {
            self.vault_dict_input.trim().to_string()
        } else {
            self.global_dict_input.trim().to_string()
        };
        if word.is_empty() {
            return;
        }
        let target_path = if is_vault {
            let Some(vault) = cx.global::<AppVaultStore>().0.read(cx).vault() else {
                self.set_error("No active vault for vault dictionary", cx);
                return;
            };
            vault.dictionary_path()
        } else {
            cx.global::<AppPathsGlobal>().0.global_dictionary_file()
        };

        match append_dictionary_word(&target_path, &word) {
            Ok(added) => {
                if is_vault {
                    self.vault_dict_input.clear();
                } else {
                    self.global_dict_input.clear();
                }
                self.reload_dictionaries(cx);
                cx.emit(SettingsEvent::SyncAllWindows {
                    reproof: true,
                    restats: false,
                    realign_typewriter: false,
                });
                if added {
                    let scope = if is_vault { "vault" } else { "global" };
                    self.set_info(format!("Added '{word}' to {scope} dictionary"), cx);
                } else {
                    self.set_info(format!("'{word}' is already in dictionary"), cx);
                }
            }
            Err(err) => {
                self.set_error(format!("Dictionary write failed: {err}"), cx);
            }
        }
    }

    pub(super) fn remove_dictionary_entry(
        &mut self,
        is_vault: bool,
        word: &str,
        cx: &mut Context<Self>,
    ) {
        let target_path = if is_vault {
            let Some(vault) = cx.global::<AppVaultStore>().0.read(cx).vault() else {
                return;
            };
            vault.dictionary_path()
        } else {
            cx.global::<AppPathsGlobal>().0.global_dictionary_file()
        };

        match remove_dictionary_word(&target_path, word) {
            Ok(_) => {
                self.reload_dictionaries(cx);
                cx.emit(SettingsEvent::SyncAllWindows {
                    reproof: true,
                    restats: false,
                    realign_typewriter: false,
                });
                self.set_info(format!("Removed '{word}' from dictionary"), cx);
            }
            Err(err) => {
                self.set_error(format!("Dictionary update failed: {err}"), cx);
            }
        }
    }

    pub(super) fn prompt_register_existing_vault(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Register Existing Vault Folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |modal, cx| {
                    let store = cx.global::<AppVaultStore>().0.clone();
                    match store.update(cx, |s, cx| s.register_and_activate_folder(folder, cx)) {
                        Ok(entry) => {
                            modal.reload_dictionaries(cx);
                            modal.refresh_vault_exists(cx);
                            cx.emit(SettingsEvent::SyncAllWindows {
                                reproof: true,
                                restats: false,
                                realign_typewriter: false,
                            });
                            modal.set_info(format!("Registered vault '{}'", entry.name), cx);
                        }
                        Err(err) => {
                            modal.set_error(format!("Vault registration failed: {err}"), cx);
                        }
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn prompt_create_new_vault_folder(&mut self, cx: &mut Context<Self>) {
        let vault_name = self.new_vault_name.trim().to_string();
        if vault_name.is_empty()
            || vault_name.contains('/')
            || vault_name.contains('\\')
            || vault_name.starts_with('.')
        {
            self.set_error("Enter a valid vault folder name first", cx);
            return;
        }

        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(format!("Choose Parent Directory for '{vault_name}'").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(parent_dir) = paths.into_iter().next()
            {
                let target_path = parent_dir.join(&vault_name);
                let _ = this.update(cx, |modal, cx| {
                    let store = cx.global::<AppVaultStore>().0.clone();
                    match store.update(cx, |s, cx| {
                        s.create_and_activate_vault(vault_name.clone(), target_path, cx)
                    }) {
                        Ok(entry) => {
                            modal.creating_vault = false;
                            modal.new_vault_name.clear();
                            modal.active_field = None;
                            modal.reload_dictionaries(cx);
                            modal.refresh_vault_exists(cx);
                            cx.emit(SettingsEvent::SyncAllWindows {
                                reproof: true,
                                restats: false,
                                realign_typewriter: false,
                            });
                            modal.set_info(format!("Created vault '{}'", entry.name), cx);
                        }
                        Err(err) => {
                            modal.set_error(format!("Create vault failed: {err}"), cx);
                        }
                    }
                });
            }
        })
        .detach();
    }

    fn active_field_buffer_mut(&mut self) -> Option<&mut String> {
        match self.active_field.as_ref()? {
            ActiveTextField::FontSearch { .. } => Some(&mut self.font_search),
            ActiveTextField::NewThemeName { .. } => Some(&mut self.new_theme_name),
            ActiveTextField::TokenHex(_) => Some(&mut self.token_hex_input),
            ActiveTextField::RuleSearch => Some(&mut self.rule_search),
            ActiveTextField::GlobalDictWord => Some(&mut self.global_dict_input),
            ActiveTextField::VaultDictWord => Some(&mut self.vault_dict_input),
            ActiveTextField::NewVaultName => Some(&mut self.new_vault_name),
            ActiveTextField::ChecklistToggleKey => None,
        }
    }

    fn after_field_text_mutated(&mut self, field: &ActiveTextField, cx: &mut Context<Self>) {
        match *field {
            ActiveTextField::TokenHex(token) => {
                let trimmed = self.token_hex_input.trim();
                if let Ok(color) = RgbaColor::from_hex(trimmed) {
                    let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
                    cx.global_mut::<AppTheme>().0.set_token(token, color);
                    let snap = cx.global::<AppTheme>().0.clone();
                    let _ = snap.save_to_dir(&themes_dir);
                    self.active_theme_has_disk_file = true;
                    cx.emit(SettingsEvent::SyncAllWindows {
                        reproof: false,
                        restats: false,
                        realign_typewriter: false,
                    });
                }
            }
            ActiveTextField::RuleSearch => {
                self.rebuild_filtered_rules();
                self.rules_scroll
                    .scroll_to_item(0, gpui::ScrollStrategy::Top);
            }
            ActiveTextField::FontSearch { .. } => {
                self.rebuild_filtered_fonts();
                self.font_picker_scroll
                    .scroll_to_item(0, gpui::ScrollStrategy::Top);
            }
            _ => {}
        }
    }

    fn commit_active_field(&mut self, cx: &mut Context<Self>) {
        let Some(field) = self.active_field.clone() else {
            return;
        };
        match field {
            ActiveTextField::FontSearch { mono } => {
                let query = self.font_search.trim().to_string();
                if !query.is_empty() {
                    let chosen = self
                        .filtered_font_indices
                        .first()
                        .and_then(|&i| self.system_fonts.get(i))
                        .cloned()
                        .unwrap_or(query);
                    if mono {
                        cx.global_mut::<AppConfigGlobal>()
                            .0
                            .appearance
                            .mono_font_family = chosen.clone();
                    } else {
                        cx.global_mut::<AppConfigGlobal>().0.appearance.font_family =
                            chosen.clone();
                    }
                    self.open_font_picker = None;
                    self.font_search.clear();
                    self.rebuild_filtered_fonts();
                    self.active_field = None;
                    self.persist_config_and_sync(false, false, true, cx);
                    self.set_info(format!("Font: {chosen}"), cx);
                } else {
                    self.active_field = None;
                    cx.notify();
                }
            }
            ActiveTextField::NewThemeName { duplicate_active } => {
                self.commit_new_or_duplicate_theme(duplicate_active, cx);
            }
            ActiveTextField::TokenHex(token) => {
                let trimmed = self.token_hex_input.trim().to_string();
                match RgbaColor::from_hex(&trimmed) {
                    Ok(color) => {
                        self.apply_active_theme_token(token, color, cx);
                        self.active_field = None;
                        self.set_info(format!("{} = {}", token.label(), color.to_hex()), cx);
                    }
                    Err(_) => {
                        self.set_error("Expected #RRGGBB or #RRGGBBAA hex color", cx);
                    }
                }
            }
            ActiveTextField::RuleSearch => {
                self.active_field = None;
                cx.notify();
            }
            ActiveTextField::GlobalDictWord => {
                self.add_dictionary_entry(false, cx);
            }
            ActiveTextField::VaultDictWord => {
                self.add_dictionary_entry(true, cx);
            }
            ActiveTextField::NewVaultName => {
                self.prompt_create_new_vault_folder(cx);
            }
            ActiveTextField::ChecklistToggleKey => {
                self.active_field = None;
                cx.notify();
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        // Cmd+, always toggles Settings closed cleanly.
        if mods.platform && key == "," {
            cx.emit(SettingsEvent::Dismiss);
            cx.stop_propagation();
            return;
        }

        // Single-key capture for the Normal-mode checklist toggle hotkey.
        if self.active_field == Some(ActiveTextField::ChecklistToggleKey) {
            if mods.platform {
                return;
            }
            match key {
                "escape" => {
                    self.active_field = None;
                    cx.notify();
                }
                "backspace" | "delete" => {
                    cx.global_mut::<AppConfigGlobal>()
                        .0
                        .editor
                        .checklist_toggle_key
                        .clear();
                    self.active_field = None;
                    self.persist_config_and_sync(false, false, false, cx);
                    self.set_info("Checklist toggle hotkey disabled", cx);
                }
                _ => {
                    if mods.control || mods.alt {
                        self.set_error("Use a single Normal-mode key without Ctrl/Option", cx);
                    } else {
                        let captured = if key == "space" {
                            Some(' ')
                        } else {
                            event.keystroke.key_char.as_deref().and_then(|kc| {
                                let mut chars = kc.chars();
                                let c = chars.next()?;
                                (chars.next().is_none() && !c.is_control()).then_some(c)
                            })
                        };
                        if let Some(ch) = captured {
                            if ch.is_ascii_digit() {
                                self.set_error("Digits 0–9 are reserved for Vim counts", cx);
                            } else {
                                cx.global_mut::<AppConfigGlobal>()
                                    .0
                                    .editor
                                    .checklist_toggle_key = ch.to_string();
                                self.active_field = None;
                                self.persist_config_and_sync(false, false, false, cx);
                                let display = if ch == ' ' {
                                    "Space".to_string()
                                } else {
                                    ch.to_string()
                                };
                                self.set_info(format!("Checklist toggle hotkey: {display}"), cx);
                            }
                        }
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        // If typing in an active text field, handle text input + paste + commit + cancel.
        if let Some(field) = self.active_field.clone() {
            if mods.platform {
                match key {
                    "v" => {
                        if let Some(clip) = cx.read_from_clipboard().and_then(|item| item.text()) {
                            let clean: String = clip
                                .chars()
                                .filter(|c| !c.is_control() && *c != '\n' && *c != '\r')
                                .collect();
                            if let Some(buf) = self.active_field_buffer_mut() {
                                buf.push_str(&clean);
                            }
                            self.after_field_text_mutated(&field, cx);
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }
                    "backspace" => {
                        if let Some(buf) = self.active_field_buffer_mut() {
                            buf.clear();
                        }
                        self.after_field_text_mutated(&field, cx);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
                return;
            }

            match (key, mods.control) {
                ("escape", _) => {
                    if let ActiveTextField::TokenHex(token) = field {
                        self.token_hex_input = cx.global::<AppTheme>().0.token(token).to_hex();
                    } else if matches!(field, ActiveTextField::NewThemeName { .. }) {
                        self.new_theme_name.clear();
                    } else if matches!(field, ActiveTextField::NewVaultName) {
                        self.creating_vault = false;
                        self.new_vault_name.clear();
                    }
                    self.active_field = None;
                    cx.notify();
                }
                ("enter", _) => {
                    self.commit_active_field(cx);
                }
                ("backspace", _) => {
                    if let Some(buf) = self.active_field_buffer_mut() {
                        buf.pop();
                    }
                    self.after_field_text_mutated(&field, cx);
                    cx.notify();
                }
                ("u", true) => {
                    if let Some(buf) = self.active_field_buffer_mut() {
                        buf.clear();
                    }
                    self.after_field_text_mutated(&field, cx);
                    cx.notify();
                }
                _ => {
                    if mods.control || mods.alt {
                        return;
                    }
                    if let Some(kc) = event.keystroke.key_char.as_deref() {
                        let mut changed = false;
                        if let Some(buf) = self.active_field_buffer_mut() {
                            for ch in kc.chars().filter(|c| !c.is_control()) {
                                buf.push(ch);
                                changed = true;
                            }
                        }
                        if changed {
                            self.after_field_text_mutated(&field, cx);
                            cx.notify();
                        }
                    } else if key == "space" {
                        if let Some(buf) = self.active_field_buffer_mut() {
                            buf.push(' ');
                        }
                        self.after_field_text_mutated(&field, cx);
                        cx.notify();
                    }
                }
            }
            cx.stop_propagation();
            return;
        }

        // Let other Cmd shortcuts pass through.
        if mods.platform {
            return;
        }

        match (key, mods.shift, mods.control) {
            ("escape", _, _) => {
                if self.open_font_picker.is_some() {
                    self.open_font_picker = None;
                    cx.notify();
                } else if self.confirm_delete_theme.is_some() {
                    self.confirm_delete_theme = None;
                    cx.notify();
                } else if self.confirm_remove_vault.is_some() {
                    self.confirm_remove_vault = None;
                    cx.notify();
                } else if self.creating_vault {
                    self.creating_vault = false;
                    cx.notify();
                } else {
                    cx.emit(SettingsEvent::Dismiss);
                }
            }
            ("1", false, false) => self.set_tab(SettingsTab::General, cx),
            ("2", false, false) => self.set_tab(SettingsTab::Appearance, cx),
            ("3", false, false) => self.set_tab(SettingsTab::Proofing, cx),
            ("4", false, false) => self.set_tab(SettingsTab::Vaults, cx),
            ("h", false, false) | ("left", false, false) => {
                self.set_tab(self.active_tab.prev(), cx);
            }
            ("l", false, false) | ("right", false, false) => {
                self.set_tab(self.active_tab.next(), cx);
            }
            ("tab", false, false) => {
                self.set_tab(self.active_tab.next(), cx);
            }
            ("tab", true, false) => {
                self.set_tab(self.active_tab.prev(), cx);
            }
            ("/", false, false) if self.active_tab == SettingsTab::Proofing => {
                self.active_field = Some(ActiveTextField::RuleSearch);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Focusable for SettingsModal {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<AppTheme>().0.clone();
        let mono: SharedString = cx
            .global::<AppConfigGlobal>()
            .0
            .appearance
            .mono_font_family
            .clone()
            .into();

        // Top tab bar (4 equal-rhythm tabs + close button).
        let mut tab_strip = sharp_div().flex_1().flex().flex_row();

        for tab in SettingsTab::ALL {
            let is_active = self.active_tab == tab;
            let num = tab.index() + 1;
            tab_strip = tab_strip.child(
                sharp_div()
                    .id(("settings-tab", tab.index()))
                    .flex_1()
                    .px(px(SPACE_3))
                    .py(px(SPACE_3))
                    .bg(if is_active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_b_2()
                    .border_color(if is_active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.subtle)
                    })
                    .border_r_1()
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(SPACE_2))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, window, cx| {
                            this.focus_handle.focus(window);
                            this.set_tab(tab, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        sharp_div()
                            .text_size(px(10.0))
                            .text_color(theme_color(theme.text.muted))
                            .child(format!("{num}")),
                    )
                    .child(
                        sharp_div()
                            .text_size(px(12.0))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active {
                                theme_color(theme.text.primary)
                            } else {
                                theme_color(theme.text.secondary)
                            })
                            .child(tab.label()),
                    ),
            );
        }

        let header = sharp_div()
            .w_full()
            .flex()
            .flex_row()
            .bg(theme_color(theme.surfaces.pane))
            .child(tab_strip)
            .child(
                sharp_div()
                    .id("settings-close-btn")
                    .px(px(SPACE_4))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_b_2()
                    .border_color(theme_color(theme.borders.subtle))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .text_color(theme_color(theme.text.secondary))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _ev, _window, cx| {
                            cx.emit(SettingsEvent::Dismiss);
                            cx.stop_propagation();
                        }),
                    )
                    .child("×"),
            );

        let body: AnyElement = match self.active_tab {
            SettingsTab::General => self.render_general_tab(&theme, cx),
            SettingsTab::Appearance => self.render_appearance_tab(&theme, cx),
            SettingsTab::Proofing => self.render_proofing_tab(&theme, cx),
            SettingsTab::Vaults => self.render_vaults_tab(&theme, cx),
        };

        let notice_el = match &self.notice {
            Some(n) => sharp_div()
                .text_size(px(11.0))
                .text_color(if n.is_error {
                    theme_color(theme.status.error)
                } else {
                    theme_color(theme.status.success)
                })
                .child(n.text.clone()),
            None => sharp_div()
                .text_size(px(11.0))
                .text_color(theme_color(theme.text.muted))
                .child("Saved automatically to TOML"),
        };

        let footer = sharp_div()
            .w_full()
            .px(px(SPACE_4))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(theme_color(theme.borders.subtle))
            .bg(theme_color(theme.surfaces.pane))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(SPACE_3))
            .child(
                sharp_div()
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.muted))
                    .child("1-4 / h l tabs · Cmd+, or Esc close"),
            )
            .child(notice_el);

        let modal_box = sharp_div()
            .w_full()
            .max_w(px(880.0))
            .h_full()
            .max_h(px(680.0))
            .bg(theme_color(theme.surfaces.modal))
            .border_1()
            .border_color(theme_color(theme.borders.focused))
            .font_family(mono)
            .text_color(theme_color(theme.text.primary))
            .key_context("SettingsModal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(header)
            .child(
                sharp_div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .child(footer);

        // Fullscreen click-outside backdrop with generous padding so the live editor canvas
        // stays visible around the edges for instant visual feedback.
        sharp_div()
            .absolute()
            .inset_0()
            .p(px(SPACE_8))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _ev, _window, cx| {
                    cx.emit(SettingsEvent::Dismiss);
                    cx.stop_propagation();
                }),
            )
            .child(modal_box)
    }
}

/// Shared sharp-cornered section header helper (4px scale, pure Theme tokens).
pub(super) fn section_header(title: &str, subtitle: &str, theme: &Theme) -> gpui::Div {
    sharp_div()
        .w_full()
        .pb(px(SPACE_2))
        .border_b_1()
        .border_color(theme_color(theme.borders.subtle))
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            sharp_div()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme_color(theme.text.accent))
                .child(title.to_uppercase()),
        )
        .child(
            sharp_div()
                .text_size(px(11.0))
                .text_color(theme_color(theme.text.muted))
                .child(subtitle.to_string()),
        )
}

/// Shared setting row container: label + description on the left, interactive control on the right.
pub(super) fn setting_row(
    title: &str,
    description: &str,
    theme: &Theme,
    control: impl IntoElement,
) -> gpui::Div {
    sharp_div()
        .w_full()
        .py(px(SPACE_3))
        .border_b_1()
        .border_color(theme_color(theme.borders.subtle))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(SPACE_4))
        .child(
            sharp_div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    sharp_div()
                        .w_full()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme_color(theme.text.primary))
                        .child(title.to_string()),
                )
                .child(
                    sharp_div()
                        .w_full()
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.secondary))
                        .child(description.to_string()),
                ),
        )
        .child(sharp_div().flex_none().max_w_full().child(control))
}

/// Shared sharp-cornered inline text input box (0px corners, insert-cursor bar when focused).
pub(super) fn sharp_text_input(
    id: impl Into<gpui::ElementId>,
    value: &str,
    placeholder: &str,
    focused: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let content = if value.is_empty() && !focused {
        sharp_div()
            .text_color(theme_color(theme.text.muted))
            .child(placeholder.to_string())
    } else if value.is_empty() {
        sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .child(
                sharp_div()
                    .w(px(2.0))
                    .h(px(14.0))
                    .bg(theme_color(theme.cursor.insert)),
            )
            .child(
                sharp_div()
                    .ml(px(SPACE_1))
                    .text_color(theme_color(theme.text.muted))
                    .child(placeholder.to_string()),
            )
    } else if focused {
        sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .child(
                sharp_div()
                    .text_color(theme_color(theme.text.primary))
                    .child(value.to_string()),
            )
            .child(
                sharp_div()
                    .w(px(2.0))
                    .h(px(14.0))
                    .bg(theme_color(theme.cursor.insert)),
            )
    } else {
        sharp_div()
            .text_color(theme_color(theme.text.primary))
            .child(value.to_string())
    };

    sharp_div()
        .id(id)
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .bg(theme_color(theme.surfaces.canvas))
        .border_1()
        .border_color(if focused {
            theme_color(theme.borders.focused)
        } else {
            theme_color(theme.borders.default)
        })
        .text_size(px(12.0))
        .cursor_text()
        .overflow_hidden()
        .child(content)
}
