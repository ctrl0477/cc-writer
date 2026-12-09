//! Proofing tab of the unified Settings view.
//!
//! Covers master Harper enable toggle, inline underlines toggle, debounce delay,
//! English dialect selector, virtualized global & vault-local custom dictionary
//! editors, and a virtualized (`uniform_list`) searchable per-rule Harper toggle list.

use super::{ActiveTextField, SettingsModal, section_header, setting_row, sharp_text_input};
use crate::ui::{
    AppConfigGlobal, AppTheme, MIN_BORDER_TEXT_INSET_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    SPACE_5, sharp_div, theme_color,
};
use crate::vault_store::AppVaultStore;
use ccw_core::config::EnglishDialect;
use ccw_core::theme::Theme;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Styled, div, prelude::*, px, uniform_list,
};
use std::ops::Range;

impl SettingsModal {
    pub(super) fn render_proofing_tab(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cfg = cx.global::<AppConfigGlobal>().0.proofing.clone();
        let active_vault_name = cx
            .global::<AppVaultStore>()
            .0
            .read(cx)
            .active_vault()
            .map(|v| v.name.clone());

        // 1. Master Harper toggle
        let master_toggle = self.toggle_button(
            "prf-enabled-toggle",
            cfg.enabled,
            "Enabled",
            "Disabled",
            theme,
            cx,
            |this, cx| {
                let next = !cx.global::<AppConfigGlobal>().0.proofing.enabled;
                cx.global_mut::<AppConfigGlobal>().0.proofing.enabled = next;
                this.persist_config_and_sync(true, false, false, cx);
                this.set_info(
                    if next {
                        "Harper proofing enabled"
                    } else {
                        "Harper proofing disabled"
                    },
                    cx,
                );
            },
        );

        // 2. Inline underlines toggle
        let underlines_toggle = self.toggle_button(
            "prf-underlines-toggle",
            cfg.inline_underlines,
            "Visible",
            "Hidden",
            theme,
            cx,
            |this, cx| {
                let next = !cx.global::<AppConfigGlobal>().0.proofing.inline_underlines;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .proofing
                    .inline_underlines = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(
                    if next {
                        "Inline proofing underlines visible"
                    } else {
                        "Inline proofing underlines hidden"
                    },
                    cx,
                );
            },
        );

        // 2b. Hover Proofing Popover toggle
        let hover_popover_toggle = self.toggle_button(
            "prf-hover-popover-toggle",
            cfg.hover_popover,
            "Enabled",
            "Disabled",
            theme,
            cx,
            |this, cx| {
                let next = !cx.global::<AppConfigGlobal>().0.proofing.hover_popover;
                cx.global_mut::<AppConfigGlobal>().0.proofing.hover_popover = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(
                    if next {
                        "Hover proofing popover enabled"
                    } else {
                        "Hover proofing popover disabled"
                    },
                    cx,
                );
            },
        );

        // 2c. Option (Alt) Cursor Quick-Fix toggle
        let alt_cursor_toggle = self.toggle_button(
            "prf-alt-cursor-toggle",
            cfg.alt_cursor_popover,
            "Enabled",
            "Disabled",
            theme,
            cx,
            |this, cx| {
                let next = !cx.global::<AppConfigGlobal>().0.proofing.alt_cursor_popover;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .proofing
                    .alt_cursor_popover = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(
                    if next {
                        "Option (Alt) cursor quick-fix enabled"
                    } else {
                        "Option (Alt) cursor quick-fix disabled"
                    },
                    cx,
                );
            },
        );

        // 3. Debounce delay
        let debounce_presets: [u64; 4] = [200, 400, 800, 1500];
        let mut debounce_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("prf-deb-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.proofing.debounce_ms;
                let next = cur.saturating_sub(100).max(100);
                cx.global_mut::<AppConfigGlobal>().0.proofing.debounce_ms = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(format!("Proofing debounce: {next} ms"), cx);
            }))
            .child(
                sharp_div()
                    .w(px(72.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(format!("{} ms", cfg.debounce_ms)),
            )
            .child(self.step_btn("prf-deb-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.proofing.debounce_ms;
                let next = (cur + 100).min(5000);
                cx.global_mut::<AppConfigGlobal>().0.proofing.debounce_ms = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(format!("Proofing debounce: {next} ms"), cx);
            }));

        for preset in debounce_presets {
            let active = cfg.debounce_ms == preset;
            debounce_ctrl = debounce_ctrl.child(
                sharp_div()
                    .id(("prf-deb-preset", preset as usize))
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .bg(if active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(if active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.subtle)
                    })
                    .text_size(px(11.0))
                    .text_color(if active {
                        theme_color(theme.text.primary)
                    } else {
                        theme_color(theme.text.secondary)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>().0.proofing.debounce_ms = preset;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info(format!("Proofing debounce: {preset} ms"), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(format!("{preset}")),
            );
        }

        // 4. English Dialect segmented selector
        let mut dialect_ctrl = sharp_div().flex().flex_row().items_center();
        for (i, dialect) in EnglishDialect::ALL.iter().copied().enumerate() {
            let active = cfg.dialect == dialect;
            dialect_ctrl = dialect_ctrl.child(
                sharp_div()
                    .id(("prf-dialect", i))
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(if active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(if active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.default)
                    })
                    .text_size(px(11.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        theme_color(theme.text.primary)
                    } else {
                        theme_color(theme.text.secondary)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>().0.proofing.dialect = dialect;
                            this.persist_config_and_sync(true, false, false, cx);
                            this.set_info(format!("Dialect: {}", dialect.label()), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(dialect.label()),
            );
        }

        // 5. Custom Dictionaries (Global + Active Vault side-by-side, virtualized)
        let dictionaries_row = sharp_div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(SPACE_3))
            .child(self.render_dictionary_card(
                false,
                "Global Dictionary",
                "Application Support/CC Writer/dictionary.txt",
                self.global_dict_words.len(),
                &self.global_dict_input,
                self.active_field == Some(ActiveTextField::GlobalDictWord),
                true,
                theme,
                cx,
            ))
            .child(
                self.render_dictionary_card(
                    true,
                    &active_vault_name
                        .as_ref()
                        .map(|v| format!("Vault Dictionary ({v})"))
                        .unwrap_or_else(|| "Vault Dictionary".to_string()),
                    "<vault>/.ccwriter/dictionary.txt",
                    self.vault_dict_words.len(),
                    &self.vault_dict_input,
                    self.active_field == Some(ActiveTextField::VaultDictWord),
                    active_vault_name.is_some(),
                    theme,
                    cx,
                ),
            );

        // 6. Virtualized Searchable Harper Lint Rules
        let rules_section = self.render_rules_section(&cfg, theme, cx);

        div()
            .id("settings-proofing-scroll")
            .rounded_none()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.proofing_scroll)
            .p(px(SPACE_5))
            .flex()
            .flex_col()
            .gap(px(SPACE_5))
            .child(
                sharp_div()
                    .flex()
                    .flex_col()
                    .child(section_header(
                        "Harper Engine",
                        "100% local spelling, grammar, and style proofing running off the UI thread.",
                        theme,
                    ))
                    .child(setting_row(
                        "Enable Harper Proofing",
                        "Master switch for background document analysis.",
                        theme,
                        master_toggle,
                    ))
                    .child(setting_row(
                        "Inline Editor Underlines",
                        "Show themed spelling, grammar, and style underlines directly on the canvas.",
                        theme,
                        underlines_toggle,
                    ))
                    .child(setting_row(
                        "Hover Proofing Popover",
                        "Show inline suggestions, ignore, and dictionary actions when hovering over underlined words.",
                        theme,
                        hover_popover_toggle,
                    ))
                    .child(setting_row(
                        "Option (Alt) Cursor Quick-Fix",
                        "Press Option (Alt) while the text cursor is on a proofing issue to open the inline menu and accept/ignore via keys (1–6, Enter, i, a, Esc).",
                        theme,
                        alt_cursor_toggle,
                    ))
                    .child(setting_row(
                        "Check Debounce Delay",
                        "Pause after typing before running Harper (higher values save battery on long drafts).",
                        theme,
                        debounce_ctrl,
                    ))
                    .child(setting_row(
                        "English Dialect",
                        "Spelling and regional variant preference for Harper.",
                        theme,
                        dialect_ctrl,
                    )),
            )
            .child(
                sharp_div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_3))
                    .child(section_header(
                        "Custom Dictionaries",
                        "Merged global and vault-specific plain-text word lists ignored by spell check.",
                        theme,
                    ))
                    .child(dictionaries_row),
            )
            .child(rules_section)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_dictionary_card(
        &self,
        is_vault: bool,
        title: &str,
        subtitle: &str,
        word_count: usize,
        input_value: &str,
        input_focused: bool,
        available: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let prefix = if is_vault { "vdict" } else { "gdict" };
        let scroll_handle = if is_vault {
            self.vault_dict_scroll.clone()
        } else {
            self.global_dict_scroll.clone()
        };

        let mut card = sharp_div()
            .flex_1()
            .p(px(SPACE_3))
            .bg(theme_color(theme.surfaces.pane))
            .border_1()
            .border_color(theme_color(theme.borders.default))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                sharp_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        sharp_div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.primary))
                            .child(title.to_string()),
                    )
                    .child(
                        sharp_div()
                            .text_size(px(10.0))
                            .text_color(theme_color(theme.text.muted))
                            .child(format!("{word_count} words")),
                    ),
            )
            .child(
                sharp_div()
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(subtitle.to_string()),
            );

        if !available {
            return card.child(
                sharp_div()
                    .py(px(SPACE_3))
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(
                        "Select or register a vault in the Vaults tab to manage vault-local words.",
                    ),
            );
        }

        let target_field = if is_vault {
            ActiveTextField::VaultDictWord
        } else {
            ActiveTextField::GlobalDictWord
        };

        card = card.child(
            sharp_div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_1))
                .child(
                    sharp_text_input(
                        (prefix, 0usize),
                        input_value,
                        "Add word…",
                        input_focused,
                        theme,
                    )
                    .flex_1()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            this.active_field = Some(target_field.clone());
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    ),
                )
                .child(
                    sharp_div()
                        .id((prefix, 1usize))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .bg(theme_color(theme.surfaces.active))
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .border_1()
                        .border_color(theme_color(theme.borders.default))
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.primary))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                this.add_dictionary_entry(is_vault, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child("+ Add"),
                ),
        );

        let list_box: AnyElement = if word_count == 0 {
            sharp_div()
                .w_full()
                .h(px(128.0))
                .bg(theme_color(theme.surfaces.canvas))
                .border_1()
                .border_color(theme_color(theme.borders.subtle))
                .p(px(SPACE_3))
                .text_size(px(11.0))
                .text_color(theme_color(theme.text.muted))
                .child("No custom words yet.")
                .into_any_element()
        } else {
            let dict_scroll = scroll_handle.clone();
            sharp_div()
                .w_full()
                .h(px(128.0))
                .bg(theme_color(theme.surfaces.canvas))
                .border_1()
                .border_color(theme_color(theme.borders.subtle))
                .overflow_hidden()
                .child(
                    uniform_list(
                        (prefix, 2usize),
                        word_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let theme = cx.global::<AppTheme>().0.clone();
                            let words = if is_vault {
                                &this.vault_dict_words
                            } else {
                                &this.global_dict_words
                            };
                            let mut items = Vec::with_capacity(range.len());
                            for idx in range {
                                let Some(word) = words.get(idx) else {
                                    continue;
                                };
                                let word_to_remove = word.clone();
                                items.push(
                                    sharp_div()
                                        .id((prefix, 100 + idx))
                                        .w_full()
                                        .h(px(28.0))
                                        .px(px(SPACE_2))
                                        .border_b_1()
                                        .border_color(theme_color(theme.borders.subtle))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            sharp_div()
                                                .flex_1()
                                                .truncate()
                                                .text_size(px(12.0))
                                                .text_color(theme_color(theme.text.primary))
                                                .child(word.clone()),
                                        )
                                        .child(
                                            sharp_div()
                                                .id((prefix, 10_000 + idx))
                                                .px(px(SPACE_1))
                                                .text_size(px(11.0))
                                                .text_color(theme_color(theme.text.muted))
                                                .hover(|s| {
                                                    s.bg(theme_color(theme.surfaces.hover))
                                                        .text_color(theme_color(theme.status.error))
                                                })
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _ev, _window, cx| {
                                                        this.remove_dictionary_entry(
                                                            is_vault,
                                                            &word_to_remove,
                                                            cx,
                                                        );
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .child("×"),
                                        ),
                                );
                            }
                            items
                        }),
                    )
                    .size_full()
                    .track_scroll(scroll_handle)
                    .on_scroll_wheel(move |_, _, cx| {
                        if dict_scroll.is_scrollable() {
                            cx.stop_propagation();
                        }
                    }),
                )
                .into_any_element()
        };

        card.child(list_box)
    }

    fn render_rules_section(
        &self,
        cfg: &ccw_core::config::ProofingConfig,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let total_rules = self.harper_rules.len();
        let enabled_total = self
            .harper_rules
            .iter()
            .filter(|r| cfg.is_rule_enabled(&r.name, r.default_enabled))
            .count();
        let filtered_len = self.filtered_rule_indices.len();

        let search_focused = self.active_field == Some(ActiveTextField::RuleSearch);
        let has_overrides = !cfg.enabled_rules.is_empty() || !cfg.disabled_rules.is_empty();

        let status_label = if self.rules_loading {
            "Loading Harper rules…".to_string()
        } else {
            format!("{filtered_len} shown · {enabled_total}/{total_rules} on")
        };

        let mut toolbar = sharp_div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                sharp_text_input(
                    "prf-rule-search",
                    &self.rule_search,
                    "Filter Harper rules (press / to search)…",
                    search_focused,
                    theme,
                )
                .flex_1()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _ev, _window, cx| {
                        this.active_field = Some(ActiveTextField::RuleSearch);
                        cx.notify();
                        cx.stop_propagation();
                    }),
                ),
            )
            .child(
                sharp_div()
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.secondary))
                    .child(status_label),
            );

        if has_overrides {
            toolbar = toolbar.child(
                sharp_div()
                    .id("prf-reset-rules")
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.secondary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>().0.proofing.reset_rules();
                            this.persist_config_and_sync(true, false, false, cx);
                            this.set_info("Reset all Harper rules to curated defaults", cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("Reset Defaults"),
            );
        }

        let rules_body: AnyElement = if self.rules_loading {
            sharp_div()
                .w_full()
                .h(px(280.0))
                .bg(theme_color(theme.surfaces.canvas))
                .border_1()
                .border_color(theme_color(theme.borders.default))
                .p(px(SPACE_4))
                .text_size(px(12.0))
                .text_color(theme_color(theme.text.muted))
                .child("Loading Harper lint rule catalog…")
                .into_any_element()
        } else if filtered_len == 0 {
            sharp_div()
                .w_full()
                .h(px(280.0))
                .bg(theme_color(theme.surfaces.canvas))
                .border_1()
                .border_color(theme_color(theme.borders.default))
                .p(px(SPACE_4))
                .text_size(px(12.0))
                .text_color(theme_color(theme.text.muted))
                .child("No Harper rules match your filter.")
                .into_any_element()
        } else {
            let rules_scroll = self.rules_scroll.clone();
            sharp_div()
                .w_full()
                .h(px(280.0))
                .bg(theme_color(theme.surfaces.canvas))
                .border_1()
                .border_color(theme_color(theme.borders.default))
                .overflow_hidden()
                .child(
                    uniform_list(
                        "prf-rules-scroll",
                        filtered_len,
                        cx.processor(|this, range: Range<usize>, _window, cx| {
                            let theme = cx.global::<AppTheme>().0.clone();
                            let cfg = cx.global::<AppConfigGlobal>().0.proofing.clone();
                            let mut items = Vec::with_capacity(range.len());

                            for row_pos in range {
                                let Some(&rule_idx) = this.filtered_rule_indices.get(row_pos)
                                else {
                                    continue;
                                };
                                let Some(rule) = this.harper_rules.get(rule_idx) else {
                                    continue;
                                };
                                let is_enabled =
                                    cfg.is_rule_enabled(&rule.name, rule.default_enabled);
                                let is_modified = is_enabled != rule.default_enabled;
                                let rule_name = rule.name.clone();
                                let default_enabled = rule.default_enabled;

                                let mut title_row = sharp_div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .child(
                                        sharp_div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if is_enabled {
                                                theme_color(theme.text.primary)
                                            } else {
                                                theme_color(theme.text.muted)
                                            })
                                            .child(rule.name.clone()),
                                    );

                                if is_modified {
                                    title_row = title_row.child(
                                        sharp_div()
                                            .px(px(SPACE_1 + MIN_BORDER_TEXT_INSET_PX))
                                            .py(px(MIN_BORDER_TEXT_INSET_PX))
                                            .bg(theme_color(theme.surfaces.overlay))
                                            .border_1()
                                            .border_color(theme_color(theme.borders.subtle))
                                            .text_size(px(9.0))
                                            .text_color(theme_color(theme.text.accent))
                                            .child("MODIFIED"),
                                    );
                                }

                                items.push(
                                    sharp_div()
                                        .id(("prf-rule-row", rule_idx))
                                        .w_full()
                                        .h(px(52.0))
                                        .px(px(SPACE_3))
                                        .border_b_1()
                                        .border_color(theme_color(theme.borders.subtle))
                                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_3))
                                        .child(
                                            sharp_div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .child(title_row)
                                                .child(
                                                    sharp_div()
                                                        .w_full()
                                                        .truncate()
                                                        .text_size(px(11.0))
                                                        .text_color(theme_color(
                                                            theme.text.secondary,
                                                        ))
                                                        .child(rule.description.clone()),
                                                ),
                                        )
                                        .child(
                                            sharp_div()
                                                .id(("prf-rule-toggle", rule_idx))
                                                .w(px(48.0))
                                                .py(px(SPACE_1))
                                                .bg(if is_enabled {
                                                    theme_color(theme.surfaces.active)
                                                } else {
                                                    theme_color(theme.surfaces.pane)
                                                })
                                                .border_1()
                                                .border_color(if is_enabled {
                                                    theme_color(theme.borders.focused)
                                                } else {
                                                    theme_color(theme.borders.subtle)
                                                })
                                                .flex()
                                                .justify_center()
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if is_enabled {
                                                    theme_color(theme.text.accent)
                                                } else {
                                                    theme_color(theme.text.muted)
                                                })
                                                .cursor_pointer()
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _ev, _window, cx| {
                                                        let next = !is_enabled;
                                                        cx.global_mut::<AppConfigGlobal>()
                                                            .0
                                                            .proofing
                                                            .set_rule_enabled(
                                                                &rule_name,
                                                                next,
                                                                default_enabled,
                                                            );
                                                        this.persist_config_and_sync(
                                                            true, false, false, cx,
                                                        );
                                                        this.set_info(
                                                            format!(
                                                                "Rule '{}': {}",
                                                                rule_name,
                                                                if next { "ON" } else { "OFF" }
                                                            ),
                                                            cx,
                                                        );
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .child(if is_enabled { "ON" } else { "OFF" }),
                                        ),
                                );
                            }

                            items
                        }),
                    )
                    .size_full()
                    .track_scroll(rules_scroll.clone())
                    .on_scroll_wheel(move |_, _, cx| {
                        if rules_scroll.is_scrollable() {
                            cx.stop_propagation();
                        }
                    }),
                )
                .into_any_element()
        };

        sharp_div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(section_header(
                "Lint Rules",
                "Toggle individual Harper rules on or off. Changes apply immediately.",
                theme,
            ))
            .child(toolbar)
            .child(rules_body)
    }
}
