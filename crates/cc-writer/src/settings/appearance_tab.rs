//! Appearance & Theme Studio tab of the unified Settings view.
//!
//! Covers typography (prose & monospace font pickers, font size, line height, heading scale),
//! the global UI corner radius, theme selection, Create / Duplicate / Import / Export `.toml` theme management, live
//! Markdown + UI canvas preview, and a complete 46-token semantic color editor.

use super::{ActiveTextField, SettingsModal, section_header, setting_row, sharp_text_input};
use crate::ui::{
    AppConfigGlobal, AppTheme, MIN_BORDER_TEXT_INSET_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    SPACE_5, UiCorners, theme_color, ui_div,
};
use ccw_core::theme::{RgbaColor, Theme, ThemeTokenCategory, ThemeTokenId};
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, SharedString, Styled, div, prelude::*, px,
    uniform_list,
};
use std::ops::Range;

impl SettingsModal {
    pub(super) fn render_appearance_tab(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app_cfg = cx.global::<AppConfigGlobal>().0.appearance.clone();
        let active_is_builtin = Theme::is_builtin_name(&theme.name);
        let active_has_disk_file = self.active_theme_has_disk_file;

        // 1. Typography Controls
        let prose_font_btn = ui_div()
            .id("app-prose-font-btn")
            .min_w(px(220.0))
            .px(px(SPACE_3))
            .py(px(SPACE_1))
            .bg(theme_color(theme.surfaces.canvas))
            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
            .border_1()
            .border_color(if self.open_font_picker == Some(false) {
                theme_color(theme.borders.focused)
            } else {
                theme_color(theme.borders.default)
            })
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, window, cx| {
                    if this.open_font_picker == Some(false) {
                        this.open_font_picker = None;
                        this.active_field = None;
                    } else {
                        this.ensure_system_fonts_loaded(window);
                        this.open_font_picker = Some(false);
                        this.font_search.clear();
                        this.rebuild_filtered_fonts();
                        this.active_field = Some(ActiveTextField::FontSearch { mono: false });
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(
                ui_div()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(app_cfg.font_family.clone()),
            )
            .child(
                ui_div()
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(if self.open_font_picker == Some(false) {
                        "▴"
                    } else {
                        "▾"
                    }),
            );

        let mono_font_btn = ui_div()
            .id("app-mono-font-btn")
            .min_w(px(220.0))
            .px(px(SPACE_3))
            .py(px(SPACE_1))
            .bg(theme_color(theme.surfaces.canvas))
            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
            .border_1()
            .border_color(if self.open_font_picker == Some(true) {
                theme_color(theme.borders.focused)
            } else {
                theme_color(theme.borders.default)
            })
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, window, cx| {
                    if this.open_font_picker == Some(true) {
                        this.open_font_picker = None;
                        this.active_field = None;
                    } else {
                        this.ensure_system_fonts_loaded(window);
                        this.open_font_picker = Some(true);
                        this.font_search.clear();
                        this.rebuild_filtered_fonts();
                        this.active_field = Some(ActiveTextField::FontSearch { mono: true });
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(
                ui_div()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(app_cfg.mono_font_family.clone()),
            )
            .child(
                ui_div()
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(if self.open_font_picker == Some(true) {
                        "▴"
                    } else {
                        "▾"
                    }),
            );

        let font_picker_panel = self
            .open_font_picker
            .map(|is_mono| self.render_font_picker(is_mono, &app_cfg, theme, cx));

        // Font size / Line height / Heading scale compact triple row
        let size_ctrl = ui_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("app-fs-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.appearance.font_size_px;
                let next = (cur - 1.0).clamp(11.0, 32.0);
                cx.global_mut::<AppConfigGlobal>().0.appearance.font_size_px = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Font size: {} px", next as u32), cx);
            }))
            .child(
                ui_div()
                    .w(px(64.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(format!("{} px", app_cfg.font_size_px.round() as u32)),
            )
            .child(self.step_btn("app-fs-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.appearance.font_size_px;
                let next = (cur + 1.0).clamp(11.0, 32.0);
                cx.global_mut::<AppConfigGlobal>().0.appearance.font_size_px = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Font size: {} px", next as u32), cx);
            }));

        let lh_ctrl = ui_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("app-lh-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.appearance.line_height;
                let next = ((cur - 0.05).clamp(1.2, 2.4) * 100.0).round() / 100.0;
                cx.global_mut::<AppConfigGlobal>().0.appearance.line_height = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Line height: {next:.2}"), cx);
            }))
            .child(
                ui_div()
                    .w(px(64.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(format!("{:.2}", app_cfg.line_height)),
            )
            .child(self.step_btn("app-lh-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.appearance.line_height;
                let next = ((cur + 0.05).clamp(1.2, 2.4) * 100.0).round() / 100.0;
                cx.global_mut::<AppConfigGlobal>().0.appearance.line_height = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Line height: {next:.2}"), cx);
            }));

        let hs_ctrl = ui_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("app-hs-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.appearance.heading_scale;
                let next = ((cur - 0.05).clamp(1.0, 1.5) * 100.0).round() / 100.0;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .appearance
                    .heading_scale = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Heading scale: {next:.2}×"), cx);
            }))
            .child(
                ui_div()
                    .w(px(64.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(format!("{:.2}×", app_cfg.heading_scale)),
            )
            .child(self.step_btn("app-hs-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.appearance.heading_scale;
                let next = ((cur + 0.05).clamp(1.0, 1.5) * 100.0).round() / 100.0;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .appearance
                    .heading_scale = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Heading scale: {next:.2}×"), cx);
            }));

        let cr_effective = app_cfg.effective_corner_radius();
        let cr_label = if cr_effective.fract() == 0.0 {
            format!("{} px", cr_effective as u32)
        } else {
            format!("{cr_effective:.1} px")
        };
        let cr_ctrl = ui_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("app-cr-dec", "−", theme, cx, |this, cx| {
                let next = cx
                    .global::<AppConfigGlobal>()
                    .0
                    .appearance
                    .stepped_corner_radius(-1.0);
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .appearance
                    .corner_radius = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(format!("Corner radius: {} px", next as u32), cx);
            }))
            .child(
                ui_div()
                    .w(px(64.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(cr_label),
            )
            .child(self.step_btn("app-cr-inc", "+", theme, cx, |this, cx| {
                let next = cx
                    .global::<AppConfigGlobal>()
                    .0
                    .appearance
                    .stepped_corner_radius(1.0);
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .appearance
                    .corner_radius = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(format!("Corner radius: {} px", next as u32), cx);
            }));

        // 2. Theme Picker & Studio Action Bar
        let mut theme_chips = ui_div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(SPACE_2));

        for (idx, name) in self.available_themes.iter().enumerate() {
            let is_active = name.eq_ignore_ascii_case(&theme.name);
            let theme_name = name.clone();
            theme_chips = theme_chips.child(
                ui_div()
                    .id(("theme-pick", idx))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(if is_active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(if is_active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.default)
                    })
                    .text_size(px(12.0))
                    .font_weight(if is_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_active {
                        theme_color(theme.text.accent)
                    } else {
                        theme_color(theme.text.primary)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            this.activate_theme_by_name(&theme_name, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(name.clone()),
            );
        }

        let mut theme_actions = ui_div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                self.action_btn("theme-new", "+ New Theme", theme, cx, |this, cx| {
                    this.confirm_delete_theme = None;
                    this.new_theme_name = "Custom Theme".to_string();
                    this.active_field = Some(ActiveTextField::NewThemeName {
                        duplicate_active: false,
                    });
                    cx.notify();
                }),
            )
            .child(
                self.action_btn("theme-dup", "Duplicate", theme, cx, |this, cx| {
                    this.confirm_delete_theme = None;
                    let cur = cx.global::<crate::ui::AppTheme>().0.name.clone();
                    this.new_theme_name = format!("{cur} Copy");
                    this.active_field = Some(ActiveTextField::NewThemeName {
                        duplicate_active: true,
                    });
                    cx.notify();
                }),
            )
            .child(
                self.action_btn("theme-import", "Import .toml…", theme, cx, |this, cx| {
                    this.prompt_import_theme(cx);
                }),
            )
            .child(
                self.action_btn("theme-export", "Export .toml…", theme, cx, |this, cx| {
                    this.prompt_export_theme(cx);
                }),
            );

        if active_has_disk_file {
            let del_label = if active_is_builtin {
                format!("Reset {}", theme.name)
            } else {
                "Delete Theme".to_string()
            };
            let current_name = theme.name.clone();
            theme_actions = theme_actions.child(
                ui_div()
                    .id("theme-del-or-reset")
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.status.error))
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.status.error))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            if active_is_builtin {
                                this.delete_or_reset_active_theme(cx);
                            } else {
                                this.confirm_delete_theme = Some(current_name.clone());
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .child(del_label),
            );
        }

        // Optional inline New / Duplicate Theme name prompt
        let new_theme_prompt =
            if let Some(ActiveTextField::NewThemeName { duplicate_active }) = self.active_field {
                let heading = if duplicate_active {
                    format!("Duplicate '{}' as:", theme.name)
                } else {
                    "New Theme Name (starts from One Dark):".to_string()
                };
                Some(
                    ui_div()
                        .w_full()
                        .p(px(SPACE_3))
                        .bg(theme_color(theme.surfaces.overlay))
                        .border_1()
                        .border_color(theme_color(theme.borders.focused))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            ui_div()
                                .text_size(px(11.0))
                                .text_color(theme_color(theme.text.secondary))
                                .child(heading),
                        )
                        .child(
                            sharp_text_input(
                                "theme-name-input",
                                &self.new_theme_name,
                                "Theme name…",
                                true,
                                theme,
                            )
                            .flex_1(),
                        )
                        .child(
                            ui_div()
                                .id("theme-name-commit")
                                .px(px(SPACE_3))
                                .py(px(SPACE_1))
                                .bg(theme_color(theme.status.accent))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme_color(theme.surfaces.canvas))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _ev, _window, cx| {
                                        this.commit_new_or_duplicate_theme(duplicate_active, cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("Create (↵)"),
                        )
                        .child(
                            ui_div()
                                .id("theme-name-cancel")
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .bg(theme_color(theme.surfaces.active))
                                .text_size(px(11.0))
                                .text_color(theme_color(theme.text.primary))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.new_theme_name.clear();
                                        this.active_field = None;
                                        cx.notify();
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("Cancel"),
                        ),
                )
            } else {
                None
            };

        // Optional confirm delete custom theme bar
        let delete_confirm_bar = self.confirm_delete_theme.as_ref().map(|target| {
            ui_div()
                .w_full()
                .p(px(SPACE_3))
                .bg(theme_color(theme.surfaces.overlay))
                .border_1()
                .border_color(theme_color(theme.status.error))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(SPACE_3))
                .child(
                    ui_div()
                        .text_size(px(12.0))
                        .text_color(theme_color(theme.text.primary))
                        .child(format!("Delete custom theme '{target}.toml'?")),
                )
                .child(
                    ui_div()
                        .flex()
                        .flex_row()
                        .gap(px(SPACE_2))
                        .child(
                            ui_div()
                                .id("theme-del-confirm-yes")
                                .px(px(SPACE_3))
                                .py(px(SPACE_1))
                                .bg(theme_color(theme.status.error))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme_color(theme.surfaces.canvas))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.delete_or_reset_active_theme(cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("Delete"),
                        )
                        .child(
                            ui_div()
                                .id("theme-del-confirm-no")
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .bg(theme_color(theme.surfaces.active))
                                .text_size(px(11.0))
                                .text_color(theme_color(theme.text.primary))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.confirm_delete_theme = None;
                                        cx.notify();
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("Cancel"),
                        ),
                )
        });

        // 3. Live Canvas Preview Card
        let preview_card = self.render_live_preview_card(theme, &app_cfg);

        // 4. Full Semantic Token Editor (all 46 tokens by category + selected token inspector)
        let token_editor = self.render_token_editor(theme, cx);

        let mut typography_sec = ui_div()
            .flex()
            .flex_col()
            .child(section_header(
                "Typography",
                "Proportional or monospace prose font, code/UI font, size, rhythm, and heading scale.",
                theme,
            ))
            .child(setting_row(
                "Prose Font Family",
                "Primary font used for headings and body prose in the editor canvas.",
                theme,
                prose_font_btn,
            ))
            .child(setting_row(
                "Monospace / UI Font Family",
                "Font used for inline code, fenced code blocks, and minimal UI surfaces.",
                theme,
                mono_font_btn,
            ));

        if let Some(picker) = font_picker_panel {
            typography_sec = typography_sec.child(picker);
        }

        typography_sec = typography_sec
            .child(setting_row(
                "Font Size",
                "Base body text size in points/pixels.",
                theme,
                size_ctrl,
            ))
            .child(setting_row(
                "Line Height",
                "Vertical line-height multiplier for prose readability.",
                theme,
                lh_ctrl,
            ))
            .child(setting_row(
                "Heading Scale",
                "Per-level typographic scaling ratio for # through #### headings.",
                theme,
                hs_ctrl,
            ))
            .child(setting_row(
                "Corner Radius",
                "Rounding applied to every panel, control, and overlay corner. 0 keeps sharp corners.",
                theme,
                cr_ctrl,
            ));

        let mut studio_sec = ui_div()
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(section_header(
                "Theme Studio",
                "Customize every single semantic color token with instant live canvas preview. Stored as TOML.",
                theme,
            ))
            .child(theme_chips)
            .child(theme_actions);

        if let Some(prompt) = new_theme_prompt {
            studio_sec = studio_sec.child(prompt);
        }
        if let Some(confirm) = delete_confirm_bar {
            studio_sec = studio_sec.child(confirm);
        }

        studio_sec = studio_sec.child(preview_card).child(token_editor);

        div()
            .id("settings-appearance-scroll")
            .ui_rounded()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.appearance_scroll)
            .p(px(SPACE_5))
            .flex()
            .flex_col()
            .gap(px(SPACE_5))
            .child(typography_sec)
            .child(studio_sec)
            .into_any_element()
    }

    fn render_font_picker(
        &self,
        is_mono: bool,
        app_cfg: &ccw_core::config::AppearanceConfig,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let current_font = if is_mono {
            &app_cfg.mono_font_family
        } else {
            &app_cfg.font_family
        };
        let is_search_focused = matches!(self.active_field, Some(ActiveTextField::FontSearch { mono }) if mono == is_mono);

        let curated: &[&str] = if is_mono {
            &[
                "Menlo",
                "SF Mono",
                "Courier New",
                "Monaco",
                "JetBrains Mono",
            ]
        } else {
            &[
                "Menlo",
                "Helvetica Neue",
                "Georgia",
                "Iowan Old Style",
                "SF Mono",
                "SF Pro Text",
                "New York",
            ]
        };

        let mut quick_row = ui_div().flex().flex_row().flex_wrap().gap(px(SPACE_1));
        for (i, &preset) in curated.iter().enumerate() {
            let installed = self
                .system_fonts
                .iter()
                .any(|f| f.eq_ignore_ascii_case(preset));
            if !installed {
                continue;
            }
            let active = current_font.eq_ignore_ascii_case(preset);
            let font_str = preset.to_string();
            quick_row = quick_row.child(
                ui_div()
                    .id(("font-preset", i))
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
                        theme_color(theme.text.accent)
                    } else {
                        theme_color(theme.text.primary)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            if is_mono {
                                cx.global_mut::<AppConfigGlobal>()
                                    .0
                                    .appearance
                                    .mono_font_family = font_str.clone();
                            } else {
                                cx.global_mut::<AppConfigGlobal>().0.appearance.font_family =
                                    font_str.clone();
                            }
                            this.open_font_picker = None;
                            this.active_field = None;
                            this.persist_config_and_sync(false, false, true, cx);
                            this.set_info(format!("Font: {font_str}"), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(preset),
            );
        }

        let filtered_len = self.filtered_font_indices.len();
        let font_picker_scroll = self.font_picker_scroll.clone();
        let list = ui_div()
            .w_full()
            .h(px(168.0))
            .bg(theme_color(theme.surfaces.canvas))
            .border_1()
            .border_color(theme_color(theme.borders.default))
            .overflow_hidden()
            .child(
                uniform_list(
                    "font-picker-scroll",
                    filtered_len,
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        let theme = cx.global::<AppTheme>().0.clone();
                        let cur_font = if is_mono {
                            cx.global::<AppConfigGlobal>()
                                .0
                                .appearance
                                .mono_font_family
                                .clone()
                        } else {
                            cx.global::<AppConfigGlobal>()
                                .0
                                .appearance
                                .font_family
                                .clone()
                        };
                        let mut items = Vec::with_capacity(range.len());
                        for pos in range {
                            let Some(&font_idx) = this.filtered_font_indices.get(pos) else {
                                continue;
                            };
                            let Some(font_name) = this.system_fonts.get(font_idx) else {
                                continue;
                            };
                            let active = cur_font.eq_ignore_ascii_case(font_name);
                            let chosen = font_name.clone();
                            let preview_family: SharedString = chosen.clone().into();
                            items.push(
                                ui_div()
                                    .id(("font-item", font_idx))
                                    .w_full()
                                    .h(px(28.0))
                                    .px(px(SPACE_3))
                                    .bg(if active {
                                        theme_color(theme.surfaces.active)
                                    } else {
                                        theme_color(theme.surfaces.canvas)
                                    })
                                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_3))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _ev, _window, cx| {
                                            if is_mono {
                                                cx.global_mut::<AppConfigGlobal>()
                                                    .0
                                                    .appearance
                                                    .mono_font_family = chosen.clone();
                                            } else {
                                                cx.global_mut::<AppConfigGlobal>()
                                                    .0
                                                    .appearance
                                                    .font_family = chosen.clone();
                                            }
                                            this.open_font_picker = None;
                                            this.active_field = None;
                                            this.persist_config_and_sync(false, false, true, cx);
                                            this.set_info(format!("Font: {chosen}"), cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child(
                                        ui_div()
                                            .flex_1()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .text_color(if active {
                                                theme_color(theme.text.accent)
                                            } else {
                                                theme_color(theme.text.primary)
                                            })
                                            .child(font_name.clone()),
                                    )
                                    .child(
                                        ui_div()
                                            .font_family(preview_family)
                                            .text_size(px(12.0))
                                            .text_color(theme_color(theme.text.secondary))
                                            .child("The quick brown fox"),
                                    ),
                            );
                        }
                        items
                    }),
                )
                .size_full()
                .track_scroll(font_picker_scroll.clone())
                .on_scroll_wheel(move |_, _, cx| {
                    if font_picker_scroll.is_scrollable() {
                        cx.stop_propagation();
                    }
                }),
            );

        ui_div()
            .w_full()
            .my(px(SPACE_2))
            .p(px(SPACE_3))
            .bg(theme_color(theme.surfaces.overlay))
            .border_1()
            .border_color(theme_color(theme.borders.focused))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                ui_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        ui_div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.secondary))
                            .child(if is_mono {
                                "Choose Monospace / UI Font"
                            } else {
                                "Choose Prose Font"
                            }),
                    )
                    .child(
                        ui_div()
                            .id("font-picker-close")
                            .px(px(SPACE_2))
                            .text_size(px(11.0))
                            .text_color(theme_color(theme.text.muted))
                            .hover(|s| s.text_color(theme_color(theme.text.primary)))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, _window, cx| {
                                    this.open_font_picker = None;
                                    this.active_field = None;
                                    cx.notify();
                                    cx.stop_propagation();
                                }),
                            )
                            .child("Close"),
                    ),
            )
            .child(quick_row)
            .child(
                sharp_text_input(
                    "font-search-input",
                    &self.font_search,
                    "Filter installed macOS fonts (or type name + Enter)…",
                    is_search_focused,
                    theme,
                )
                .w_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _ev, _window, cx| {
                        this.active_field = Some(ActiveTextField::FontSearch { mono: is_mono });
                        cx.notify();
                        cx.stop_propagation();
                    }),
                ),
            )
            .child(list)
    }

    fn render_live_preview_card(
        &self,
        theme: &Theme,
        app_cfg: &ccw_core::config::AppearanceConfig,
    ) -> gpui::Div {
        let pick_installed = |requested: &str, is_mono: bool| -> SharedString {
            if let Some(exact) = self
                .system_fonts
                .iter()
                .find(|f| f.eq_ignore_ascii_case(requested))
            {
                return exact.clone().into();
            }
            let lower = requested.to_ascii_lowercase();
            let fallback = if is_mono || lower.contains("mono") || lower.contains("courier") {
                "Menlo"
            } else {
                "Helvetica Neue"
            };
            fallback.into()
        };
        let prose_font: SharedString = pick_installed(&app_cfg.font_family, false);
        let mono_font: SharedString = pick_installed(&app_cfg.mono_font_family, true);
        let base_fs = app_cfg.font_size_px.clamp(12.0, 20.0);
        let h1_fs = (base_fs * app_cfg.heading_scale.clamp(1.0, 1.5)).round();

        ui_div()
            .w_full()
            .bg(theme_color(theme.surfaces.canvas))
            .border_1()
            .border_color(theme_color(theme.borders.default))
            .p(px(SPACE_4))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                ui_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pb(px(SPACE_2))
                    .border_b_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .child(
                        ui_div()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.muted))
                            .child(format!("LIVE CANVAS PREVIEW · {}", theme.name.to_uppercase())),
                    )
                    .child(
                        ui_div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(cursor_badge("N", theme.cursor.normal, theme))
                            .child(cursor_badge("I", theme.cursor.insert, theme))
                            .child(cursor_badge("V", theme.cursor.visual, theme))
                            .child(cursor_badge("R", theme.cursor.replace, theme)),
                    ),
            )
            // YAML Frontmatter preview
            .child(
                ui_div()
                    .font_family(mono_font.clone())
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.markdown.frontmatter))
                    .child("--- title: Live Theme Preview ---"),
            )
            // Outdented Heading preview
            .child(
                ui_div()
                    .font_family(prose_font.clone())
                    .text_size(px(h1_fs))
                    .font_weight(FontWeight::BOLD)
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(SPACE_2))
                    .child(
                        ui_div()
                            .text_color(theme_color(theme.markdown.heading_marker))
                            .child("#"),
                    )
                    .child(
                        ui_div()
                            .text_color(theme_color(theme.markdown.heading))
                            .child("Distraction-Free Prose"),
                    ),
            )
            // Styled Markdown prose line with bold, italic, inline code, link, comment highlight
            .child(
                ui_div()
                    .font_family(prose_font.clone())
                    .text_size(px(base_fs))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_baseline()
                    .gap(px(SPACE_1))
                    .child(
                        ui_div()
                            .text_color(theme_color(theme.text.primary))
                            .child("Write"),
                    )
                    .child(
                        ui_div()
                            .flex()
                            .flex_row()
                            .child(
                                ui_div()
                                    .text_color(theme_color(theme.markdown.syntax_marker))
                                    .child("**"),
                            )
                            .child(
                                ui_div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme_color(theme.markdown.bold))
                                    .child("bold"),
                            )
                            .child(
                                ui_div()
                                    .text_color(theme_color(theme.markdown.syntax_marker))
                                    .child("**"),
                            ),
                    )
                    .child(
                        ui_div()
                            .flex()
                            .flex_row()
                            .child(
                                ui_div()
                                    .text_color(theme_color(theme.markdown.syntax_marker))
                                    .child("*"),
                            )
                            .child(
                                ui_div()
                                    .italic()
                                    .text_color(theme_color(theme.markdown.italic))
                                    .child("italic"),
                            )
                            .child(
                                ui_div()
                                    .text_color(theme_color(theme.markdown.syntax_marker))
                                    .child("*"),
                            ),
                    )
                    .child(
                        ui_div()
                            .px(px(SPACE_1))
                            .bg(theme_color(theme.surfaces.inline_code))
                            .font_family(mono_font.clone())
                            .text_color(theme_color(theme.markdown.code))
                            .child("`code`"),
                    )
                    .child(
                        ui_div()
                            .px(px(SPACE_1))
                            .bg(theme_color(theme.comments.anchor_highlight))
                            .text_color(theme_color(theme.text.primary))
                            .child("commented span"),
                    )
                    .child(
                        ui_div()
                            .text_color(theme_color(theme.markdown.link_text))
                            .child("[link]"),
                    )
                    .child(
                        ui_div()
                            .text_color(theme_color(theme.markdown.link_url))
                            .child("(toml)"),
                    )
                    .child(
                        ui_div()
                            .text_color(theme_color(theme.text.dimmed_focus))
                            .child("dimmed focus"),
                    ),
            )
            // Blockquote + Harper underlines preview
            .child(
                ui_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_3))
                    .child(
                        ui_div()
                            .pl(px(SPACE_2))
                            .border_l_2()
                            .border_color(theme_color(theme.markdown.blockquote_bar))
                            .font_family(prose_font)
                            .text_size(px(12.0))
                            .text_color(theme_color(theme.markdown.blockquote_text))
                            .child("> Blockquote rhythm & selection"),
                    )
                    .child(
                        ui_div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_3))
                            .text_size(px(12.0))
                            .child(
                                ui_div()
                                    .pb(px(MIN_BORDER_TEXT_INSET_PX))
                                    .border_b_2()
                                    .border_color(theme_color(theme.proof.spelling))
                                    .text_color(theme_color(theme.text.primary))
                                    .child("speling"),
                            )
                            .child(
                                ui_div()
                                    .pb(px(MIN_BORDER_TEXT_INSET_PX))
                                    .border_b_2()
                                    .border_color(theme_color(theme.proof.grammar))
                                    .text_color(theme_color(theme.text.primary))
                                    .child("a apple"),
                            )
                            .child(
                                ui_div()
                                    .pb(px(MIN_BORDER_TEXT_INSET_PX))
                                    .border_b_2()
                                    .border_color(theme_color(theme.proof.style))
                                    .text_color(theme_color(theme.text.primary))
                                    .child("very unique"),
                            ),
                    ),
            )
    }

    fn render_token_editor(&mut self, theme: &Theme, cx: &mut Context<Self>) -> gpui::Div {
        // Category selector tabs
        let mut cat_tabs = ui_div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .border_b_1()
            .border_color(theme_color(theme.borders.default));

        for (i, cat) in ThemeTokenCategory::ALL.iter().copied().enumerate() {
            let active = self.active_token_category == cat;
            cat_tabs = cat_tabs.child(
                ui_div()
                    .id(("tok-cat", i))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(if active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_b_2()
                    .border_color(if active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.surfaces.pane)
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
                            this.active_token_category = cat;
                            let tokens = ThemeTokenId::tokens_in_category(cat);
                            if let Some(first) = tokens.first().copied() {
                                this.select_token(first, cx);
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .child(cat.label()),
            );
        }

        // Left column: token list in selected category
        let tokens = ThemeTokenId::tokens_in_category(self.active_token_category);
        let mut token_list = ui_div()
            .flex_1()
            .bg(theme_color(theme.surfaces.pane))
            .border_1()
            .border_color(theme_color(theme.borders.default))
            .flex()
            .flex_col();

        for (idx, tok) in tokens.into_iter().enumerate() {
            let color = theme.token(tok);
            let is_selected = self.selected_token == tok;
            token_list = token_list.child(
                ui_div()
                    .id(("tok-row", idx))
                    .w_full()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(if is_selected {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_l_2()
                    .border_color(if is_selected {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .border_b_1()
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            this.select_token(tok, cx);
                            this.active_field = Some(ActiveTextField::TokenHex(tok));
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        ui_div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                ui_div()
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .bg(theme_color(color))
                                    .border_1()
                                    .border_color(theme_color(theme.borders.default)),
                            )
                            .child(
                                ui_div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        ui_div()
                                            .text_size(px(12.0))
                                            .text_color(theme_color(theme.text.primary))
                                            .child(tok.label()),
                                    )
                                    .child(
                                        ui_div()
                                            .text_size(px(10.0))
                                            .text_color(theme_color(theme.text.muted))
                                            .child(tok.key()),
                                    ),
                            ),
                    )
                    .child(
                        ui_div()
                            .text_size(px(11.0))
                            .text_color(theme_color(theme.text.secondary))
                            .child(color.to_hex()),
                    ),
            );
        }

        // Right column: Selected Token Inspector (Hex + RGBA channel steppers)
        let sel = self.selected_token;
        let cur_color = theme.token(sel);
        let hex_focused =
            matches!(self.active_field, Some(ActiveTextField::TokenHex(t)) if t == sel);
        let hex_valid = RgbaColor::from_hex(self.token_hex_input.trim()).is_ok();

        let inspector = ui_div()
            .w(px(300.0))
            .p(px(SPACE_3))
            .bg(theme_color(theme.surfaces.pane))
            .border_1()
            .border_color(theme_color(theme.borders.default))
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(
                ui_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_3))
                    .child(
                        ui_div()
                            .w(px(36.0))
                            .h(px(36.0))
                            .bg(theme_color(cur_color))
                            .border_1()
                            .border_color(theme_color(theme.borders.default)),
                    )
                    .child(
                        ui_div()
                            .flex()
                            .flex_col()
                            .child(
                                ui_div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme_color(theme.text.primary))
                                    .child(sel.label()),
                            )
                            .child(
                                ui_div()
                                    .text_size(px(10.0))
                                    .text_color(theme_color(theme.text.muted))
                                    .child(sel.key()),
                            ),
                    ),
            )
            .child(
                ui_div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        ui_div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .child(
                                ui_div()
                                    .text_size(px(10.0))
                                    .text_color(theme_color(theme.text.secondary))
                                    .child("HEX (#RRGGBB or #RRGGBBAA)"),
                            )
                            .child(
                                ui_div()
                                    .text_size(px(10.0))
                                    .text_color(if hex_valid {
                                        theme_color(theme.status.success)
                                    } else {
                                        theme_color(theme.status.error)
                                    })
                                    .child(if hex_valid { "Valid" } else { "Invalid" }),
                            ),
                    )
                    .child(
                        sharp_text_input(
                            "tok-hex-input",
                            &self.token_hex_input,
                            "#282c34",
                            hex_focused,
                            theme,
                        )
                        .w_full()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                this.active_field = Some(ActiveTextField::TokenHex(sel));
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        ),
                    ),
            )
            .child(self.channel_row("R", cur_color.r, sel, 0, theme, cx))
            .child(self.channel_row("G", cur_color.g, sel, 1, theme, cx))
            .child(self.channel_row("B", cur_color.b, sel, 2, theme, cx))
            .child(self.channel_row("A", cur_color.a, sel, 3, theme, cx))
            .child({
                let reset_baseline =
                    Theme::builtin_by_name(&theme.name).unwrap_or_else(Theme::one_dark);
                let reset_label = format!("Reset Token to {}", reset_baseline.name);
                let default_color = reset_baseline.token(sel);
                ui_div()
                    .id("tok-reset-one-dark")
                    .w_full()
                    .py(px(SPACE_2))
                    .bg(theme_color(theme.surfaces.overlay))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.secondary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            this.apply_active_theme_token(sel, default_color, cx);
                            this.set_info(
                                format!("Reset {} to {}", sel.label(), default_color.to_hex()),
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(reset_label)
            });

        ui_div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(cat_tabs)
            .child(
                ui_div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(SPACE_3))
                    .child(token_list)
                    .child(inspector),
            )
    }

    fn channel_row(
        &self,
        label: &'static str,
        val: u8,
        token: ThemeTokenId,
        channel_idx: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let ratio = (val as f32 / 255.0).clamp(0.0, 1.0);
        let fill_w = (ratio * 100.0).round();

        let adjust = move |delta: i16, this: &mut Self, cx: &mut Context<Self>| {
            let mut c = cx.global::<crate::ui::AppTheme>().0.token(token);
            let slot = match channel_idx {
                0 => &mut c.r,
                1 => &mut c.g,
                2 => &mut c.b,
                _ => &mut c.a,
            };
            *slot = (*slot as i16 + delta).clamp(0, 255) as u8;
            this.apply_active_theme_token(token, c, cx);
        };

        ui_div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                ui_div()
                    .w(px(16.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme_color(theme.text.secondary))
                    .child(label),
            )
            .child(
                ui_div()
                    .id(("ch-dec16", channel_idx))
                    .px(px(SPACE_1))
                    .py(px(MIN_BORDER_TEXT_INSET_PX))
                    .bg(theme_color(theme.surfaces.overlay))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.secondary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            adjust(-16, this, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("−16"),
            )
            .child(
                ui_div()
                    .id(("ch-dec1", channel_idx))
                    .px(px(SPACE_1))
                    .py(px(MIN_BORDER_TEXT_INSET_PX))
                    .bg(theme_color(theme.surfaces.overlay))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.primary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            adjust(-1, this, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("−"),
            )
            .child(
                ui_div()
                    .w(px(100.0))
                    .h(px(16.0))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .flex_row()
                    .child(
                        ui_div()
                            .w(px(fill_w))
                            .h_full()
                            .bg(theme_color(theme.status.accent)),
                    ),
            )
            .child(
                ui_div()
                    .id(("ch-inc1", channel_idx))
                    .px(px(SPACE_1))
                    .py(px(MIN_BORDER_TEXT_INSET_PX))
                    .bg(theme_color(theme.surfaces.overlay))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.primary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            adjust(1, this, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("+"),
            )
            .child(
                ui_div()
                    .id(("ch-inc16", channel_idx))
                    .px(px(SPACE_1))
                    .py(px(MIN_BORDER_TEXT_INSET_PX))
                    .bg(theme_color(theme.surfaces.overlay))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.secondary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            adjust(16, this, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("+16"),
            )
            .child(
                ui_div()
                    .w(px(28.0))
                    .flex()
                    .justify_end()
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(format!("{val:02x}")),
            )
    }

    pub(super) fn action_btn(
        &self,
        id: &'static str,
        label: &'static str,
        theme: &Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        ui_div()
            .id(id)
            .px(px(SPACE_3))
            .py(px(SPACE_1))
            .bg(theme_color(theme.surfaces.pane))
            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
            .border_1()
            .border_color(theme_color(theme.borders.default))
            .text_size(px(11.0))
            .text_color(theme_color(theme.text.primary))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _ev, _window, cx| {
                    on_click(this, cx);
                    cx.stop_propagation();
                }),
            )
            .child(label)
    }
}

fn cursor_badge(mode: &'static str, color: RgbaColor, theme: &Theme) -> gpui::Div {
    ui_div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_1))
        .child(ui_div().w(px(8.0)).h(px(12.0)).bg(theme_color(color)))
        .child(
            ui_div()
                .text_size(px(10.0))
                .text_color(theme_color(theme.text.muted))
                .child(mode),
        )
}
