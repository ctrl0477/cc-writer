//! General & Editor tab of the unified Settings view.
//!
//! Covers auto-save debounce, typewriter scrolling & vertical offset, focus dimming,
//! visual vs. logical `j`/`k` motions, prose measure (line width), transient mode
//! overlay behavior, and reading speed (WPM).

use super::{ActiveTextField, SettingsModal, section_header, setting_row};
use crate::ui::{AppConfigGlobal, SPACE_1, SPACE_2, SPACE_3, SPACE_5, sharp_div, theme_color};
use ccw_core::config::FocusDimmingMode;
use ccw_core::theme::Theme;
use gpui::{AnyElement, Context, FontWeight, MouseButton, Styled, div, prelude::*, px};

impl SettingsModal {
    pub(super) fn render_general_tab(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cfg = cx.global::<AppConfigGlobal>().0.editor.clone();

        // 1. Auto-save debounce
        let autosave_presets: [u64; 4] = [250, 500, 1000, 2000];
        let mut autosave_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("gen-as-dec", "−", theme, cx, |this, cx| {
                let cur = cx
                    .global::<AppConfigGlobal>()
                    .0
                    .editor
                    .auto_save_debounce_ms;
                let next = cur.saturating_sub(250).max(100);
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .auto_save_debounce_ms = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(format!("Auto-save debounce: {next} ms"), cx);
            }))
            .child(
                sharp_div()
                    .w(px(76.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(format!("{} ms", cfg.auto_save_debounce_ms)),
            )
            .child(self.step_btn("gen-as-inc", "+", theme, cx, |this, cx| {
                let cur = cx
                    .global::<AppConfigGlobal>()
                    .0
                    .editor
                    .auto_save_debounce_ms;
                let next = (cur + 250).min(10_000);
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .auto_save_debounce_ms = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(format!("Auto-save debounce: {next} ms"), cx);
            }));

        for preset in autosave_presets {
            let active = cfg.auto_save_debounce_ms == preset;
            autosave_ctrl = autosave_ctrl.child(
                sharp_div()
                    .id(("gen-as-preset", preset as usize))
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
                            cx.global_mut::<AppConfigGlobal>()
                                .0
                                .editor
                                .auto_save_debounce_ms = preset;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info(format!("Auto-save debounce: {preset} ms"), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(format!("{preset}")),
            );
        }

        // 2. Typewriter scrolling toggle + offset
        let tw_toggle = self.toggle_button(
            "gen-tw-toggle",
            cfg.typewriter_scrolling,
            "On",
            "Off",
            theme,
            cx,
            |this, cx| {
                let next = !cx.global::<AppConfigGlobal>().0.editor.typewriter_scrolling;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .typewriter_scrolling = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(
                    if next {
                        "Typewriter scrolling enabled"
                    } else {
                        "Typewriter scrolling disabled"
                    },
                    cx,
                );
            },
        );

        let tw_pct = (cfg.typewriter_offset * 100.0).round() as i32;
        let tw_offset_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("gen-twoff-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.typewriter_offset;
                let next = ((cur - 0.02).clamp(0.15, 0.85) * 100.0).round() / 100.0;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .typewriter_offset = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(
                    format!("Typewriter anchor: {}%", (next * 100.0).round() as i32),
                    cx,
                );
            }))
            .child(
                sharp_div()
                    .w(px(64.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(format!("{tw_pct}%")),
            )
            .child(self.step_btn("gen-twoff-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.typewriter_offset;
                let next = ((cur + 0.02).clamp(0.15, 0.85) * 100.0).round() / 100.0;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .typewriter_offset = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(
                    format!("Typewriter anchor: {}%", (next * 100.0).round() as i32),
                    cx,
                );
            }))
            .child(
                sharp_div()
                    .id("gen-twoff-reset")
                    .ml(px(SPACE_1))
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.secondary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>()
                                .0
                                .editor
                                .typewriter_offset = 0.42;
                            this.persist_config_and_sync(false, false, true, cx);
                            this.set_info("Typewriter anchor reset to 42%", cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("42%"),
            );

        // 2b. Rendered Markdown toggle
        let render_md_toggle = self.toggle_button(
            "gen-render-md-toggle",
            cfg.render_markdown,
            "On",
            "Off",
            theme,
            cx,
            |this, cx| {
                let next = !cx.global::<AppConfigGlobal>().0.editor.render_markdown;
                cx.global_mut::<AppConfigGlobal>().0.editor.render_markdown = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(
                    if next {
                        "Rendered Markdown enabled (Cmd+E / :render)"
                    } else {
                        "Rendered Markdown disabled (Styled Raw Markdown)"
                    },
                    cx,
                );
            },
        );

        // 3. Focus Dimming segmented selector
        let mut focus_ctrl = sharp_div().flex().flex_row().items_center();
        for (i, mode) in FocusDimmingMode::ALL.iter().copied().enumerate() {
            let active = cfg.focus_dimming == mode;
            focus_ctrl = focus_ctrl.child(
                sharp_div()
                    .id(("gen-focus-mode", i))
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
                    .text_size(px(12.0))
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
                            cx.global_mut::<AppConfigGlobal>().0.editor.focus_dimming = mode;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info(format!("Focus dimming: {}", mode.label()), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(mode.label()),
            );
        }

        // 4. Visual vs Logical j/k
        let motion_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .child(
                sharp_div()
                    .id("gen-motion-visual")
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(if cfg.visual_line_motions {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(if cfg.visual_line_motions {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.default)
                    })
                    .text_size(px(12.0))
                    .font_weight(if cfg.visual_line_motions {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if cfg.visual_line_motions {
                        theme_color(theme.text.primary)
                    } else {
                        theme_color(theme.text.secondary)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>()
                                .0
                                .editor
                                .visual_line_motions = true;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info("j/k move by visual (wrapped) line", cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("Visual (Wrapped)"),
            )
            .child(
                sharp_div()
                    .id("gen-motion-logical")
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(if !cfg.visual_line_motions {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(if !cfg.visual_line_motions {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.default)
                    })
                    .text_size(px(12.0))
                    .font_weight(if !cfg.visual_line_motions {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if !cfg.visual_line_motions {
                        theme_color(theme.text.primary)
                    } else {
                        theme_color(theme.text.secondary)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>()
                                .0
                                .editor
                                .visual_line_motions = false;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info("j/k move by logical line", cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("Logical"),
            );

        // 4b. Checklist toggle hotkey (Normal mode)
        let capturing_checklist_key =
            self.active_field == Some(ActiveTextField::ChecklistToggleKey);
        let checklist_key_char = cfg.checklist_toggle_char();
        let checklist_key_label = if capturing_checklist_key {
            "Press a key…".to_string()
        } else {
            match checklist_key_char {
                Some(' ') => "Space".to_string(),
                Some(ch) => ch.to_string(),
                None => "Disabled".to_string(),
            }
        };
        let mut checklist_key_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                sharp_div()
                    .id("gen-checklist-key-btn")
                    .min_w(px(88.0))
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(if capturing_checklist_key {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.canvas)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(if capturing_checklist_key {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.default)
                    })
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(12.0))
                    .font_weight(if capturing_checklist_key || checklist_key_char.is_some() {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if capturing_checklist_key {
                        theme_color(theme.text.accent)
                    } else if checklist_key_char.is_some() {
                        theme_color(theme.text.primary)
                    } else {
                        theme_color(theme.text.muted)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            if this.active_field == Some(ActiveTextField::ChecklistToggleKey) {
                                this.active_field = None;
                            } else {
                                this.active_field = Some(ActiveTextField::ChecklistToggleKey);
                                this.set_info(
                                    "Press any Normal-mode key (Backspace to disable, Esc to cancel)",
                                    cx,
                                );
                            }
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .child(checklist_key_label),
            );
        if checklist_key_char != Some('m') {
            checklist_key_ctrl = checklist_key_ctrl.child(
                sharp_div()
                    .id("gen-checklist-key-reset")
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.secondary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>()
                                .0
                                .editor
                                .checklist_toggle_key = "m".to_string();
                            this.active_field = None;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info("Checklist toggle hotkey reset to m", cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("Reset (m)"),
            );
        }
        if checklist_key_char.is_some() {
            checklist_key_ctrl = checklist_key_ctrl.child(
                sharp_div()
                    .id("gen-checklist-key-disable")
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.subtle))
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.secondary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            cx.global_mut::<AppConfigGlobal>()
                                .0
                                .editor
                                .checklist_toggle_key
                                .clear();
                            this.active_field = None;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info("Checklist toggle hotkey disabled", cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("Disable"),
            );
        }

        // 5. Line measure (prose width px)
        let measure_presets: [u32; 4] = [600, 720, 840, 960];
        let mut measure_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("gen-lw-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.line_width_px;
                let next = (cur - 20.0).clamp(440.0, 1200.0);
                cx.global_mut::<AppConfigGlobal>().0.editor.line_width_px = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Line width: {} px", next as u32), cx);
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
                    .child(format!("{} px", cfg.line_width_px.round() as u32)),
            )
            .child(self.step_btn("gen-lw-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.line_width_px;
                let next = (cur + 20.0).clamp(440.0, 1200.0);
                cx.global_mut::<AppConfigGlobal>().0.editor.line_width_px = next;
                this.persist_config_and_sync(false, false, true, cx);
                this.set_info(format!("Line width: {} px", next as u32), cx);
            }));

        for preset in measure_presets {
            let active = (cfg.line_width_px - preset as f32).abs() < 1.0;
            measure_ctrl = measure_ctrl.child(
                sharp_div()
                    .id(("gen-lw-preset", preset as usize))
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
                            cx.global_mut::<AppConfigGlobal>().0.editor.line_width_px =
                                preset as f32;
                            this.persist_config_and_sync(false, false, true, cx);
                            this.set_info(format!("Line width: {preset} px"), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(format!("{preset}")),
            );
        }

        // 6. System clipboard sync + transient mode overlay behavior
        let clipboard_sync_toggle = self.toggle_button(
            "gen-clipboard-sync-toggle",
            cfg.sync_system_clipboard,
            "On",
            "Off",
            theme,
            cx,
            |this, cx| {
                let next = !cx
                    .global::<AppConfigGlobal>()
                    .0
                    .editor
                    .sync_system_clipboard;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .sync_system_clipboard = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(
                    if next {
                        "Vim clipboard synced with macOS pasteboard"
                    } else {
                        "Vim clipboard isolated (use \"+y / \"+p for system clipboard)"
                    },
                    cx,
                );
            },
        );

        let mode_overlay_toggle = self.toggle_button(
            "gen-overlay-toggle",
            cfg.show_mode_change_overlay,
            "Show",
            "Silent",
            theme,
            cx,
            |this, cx| {
                let next = !cx
                    .global::<AppConfigGlobal>()
                    .0
                    .editor
                    .show_mode_change_overlay;
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .show_mode_change_overlay = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(
                    if next {
                        "Mode-change overlay enabled"
                    } else {
                        "Mode-change overlay silenced (cursor shapes still active)"
                    },
                    cx,
                );
            },
        );

        let overlay_hide_label = if cfg.mode_overlay_hide_ms == 0 {
            "Sticky".to_string()
        } else {
            format!("{} ms", cfg.mode_overlay_hide_ms)
        };
        let overlay_presets: [(u64, &str); 4] =
            [(0, "Sticky"), (1000, "1s"), (1500, "1.5s"), (3000, "3s")];
        let mut overlay_delay_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("gen-ov-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.mode_overlay_hide_ms;
                let next = cur.saturating_sub(250);
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .mode_overlay_hide_ms = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(
                    if next == 0 {
                        "Overlay hide delay: Sticky".to_string()
                    } else {
                        format!("Overlay hide delay: {next} ms")
                    },
                    cx,
                );
            }))
            .child(
                sharp_div()
                    .w(px(76.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(overlay_hide_label),
            )
            .child(self.step_btn("gen-ov-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.mode_overlay_hide_ms;
                let next = (cur + 250).min(10_000);
                cx.global_mut::<AppConfigGlobal>()
                    .0
                    .editor
                    .mode_overlay_hide_ms = next;
                this.persist_config_and_sync(false, false, false, cx);
                this.set_info(format!("Overlay hide delay: {next} ms"), cx);
            }));

        for (ms, label) in overlay_presets {
            let active = cfg.mode_overlay_hide_ms == ms;
            overlay_delay_ctrl = overlay_delay_ctrl.child(
                sharp_div()
                    .id(("gen-ov-preset", ms as usize))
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
                            cx.global_mut::<AppConfigGlobal>()
                                .0
                                .editor
                                .mode_overlay_hide_ms = ms;
                            this.persist_config_and_sync(false, false, false, cx);
                            this.set_info(format!("Overlay timing: {label}"), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(label),
            );
        }

        // 7. Reading speed (WPM)
        let wpm_ctrl = sharp_div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(self.step_btn("gen-wpm-dec", "−", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.reading_wpm;
                let next = cur.saturating_sub(25).max(100);
                cx.global_mut::<AppConfigGlobal>().0.editor.reading_wpm = next;
                this.persist_config_and_sync(false, true, false, cx);
                this.set_info(format!("Reading speed: {next} WPM"), cx);
            }))
            .child(
                sharp_div()
                    .w(px(84.0))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .child(format!("{} WPM", cfg.reading_wpm)),
            )
            .child(self.step_btn("gen-wpm-inc", "+", theme, cx, |this, cx| {
                let cur = cx.global::<AppConfigGlobal>().0.editor.reading_wpm;
                let next = (cur + 25).min(600);
                cx.global_mut::<AppConfigGlobal>().0.editor.reading_wpm = next;
                this.persist_config_and_sync(false, true, false, cx);
                this.set_info(format!("Reading speed: {next} WPM"), cx);
            }));

        div()
            .id("settings-general-scroll")
            .rounded_none()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.general_scroll)
            .p(px(SPACE_5))
            .flex()
            .flex_col()
            .gap(px(SPACE_5))
            .child(
                sharp_div()
                    .flex()
                    .flex_col()
                    .child(section_header(
                        "Canvas & Scrolling",
                        "Distraction-free prose geometry, typewriter anchoring, and focus dimming.",
                        theme,
                    ))
                    .child(setting_row(
                        "Line Width (Measure)",
                        "Maximum centered prose column width in pixels.",
                        theme,
                        measure_ctrl,
                    ))
                    .child(setting_row(
                        "Typewriter Scrolling",
                        "Keep the active line anchored vertically as you write.",
                        theme,
                        tw_toggle,
                    ))
                    .child(setting_row(
                        "Typewriter Vertical Offset",
                        "Vertical anchor position from top of window (default 42%).",
                        theme,
                        tw_offset_ctrl,
                    ))
                    .child(setting_row(
                        "Rendered Markdown",
                        "Render formatted Markdown on inactive lines (tables, framed code blocks, checkboxes, collapsed frontmatter). Toggle via Cmd+E or :render.",
                        theme,
                        render_md_toggle,
                    ))
                    .child(setting_row(
                        "Focus Dimming",
                        "Dim non-active text to keep attention on the current sentence or paragraph.",
                        theme,
                        focus_ctrl,
                    )),
            )
            .child(
                sharp_div()
                    .flex()
                    .flex_col()
                    .child(section_header(
                        "Vim & Transient Overlay",
                        "Line navigation behavior and minimal bottom feedback overlay timing.",
                        theme,
                    ))
                    .child(setting_row(
                        "j / k Line Motion",
                        "Visual moves across wrapped prose lines (gj/gk logical); Logical swaps them.",
                        theme,
                        motion_ctrl,
                    ))
                    .child(setting_row(
                        "Checklist Toggle Hotkey",
                        "Normal-mode key to toggle Markdown task checkboxes (- [ ] / - [x]). Click to record.",
                        theme,
                        checklist_key_ctrl,
                    ))
                    .child(setting_row(
                        "Sync macOS Clipboard",
                        "Sync unnamed Vim register (y, d, p, P) natively with macOS pasteboard and clipboard managers like Alfred.",
                        theme,
                        clipboard_sync_toggle,
                    ))
                    .child(setting_row(
                        "Mode-Change Overlay",
                        "Briefly display mode label on Normal/Insert/Visual/Replace transitions.",
                        theme,
                        mode_overlay_toggle,
                    ))
                    .child(setting_row(
                        "Transient Overlay Auto-Hide",
                        "Duration before mode/status notices fade out (Sticky keeps until next event).",
                        theme,
                        overlay_delay_ctrl,
                    )),
            )
            .child(
                sharp_div()
                    .flex()
                    .flex_col()
                    .child(section_header(
                        "Saving & Statistics",
                        "Debounced disk auto-save timing and reading-time calibration.",
                        theme,
                    ))
                    .child(setting_row(
                        "Auto-Save Debounce",
                        "Delay after typing before writing changes automatically (Cmd+S / :w save immediately).",
                        theme,
                        autosave_ctrl,
                    ))
                    .child(setting_row(
                        "Reading Speed",
                        "Words per minute used to compute estimated reading time in Stats.",
                        theme,
                        wpm_ctrl,
                    )),
            )
            .into_any_element()
    }

    pub(super) fn step_btn(
        &self,
        id: &'static str,
        label: &'static str,
        theme: &Theme,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        sharp_div()
            .id(id)
            .w(px(28.0))
            .py(px(SPACE_1))
            .bg(theme_color(theme.surfaces.pane))
            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
            .border_1()
            .border_color(theme_color(theme.borders.default))
            .flex()
            .justify_center()
            .items_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn toggle_button(
        &self,
        id: &'static str,
        enabled: bool,
        on_label: &'static str,
        off_label: &'static str,
        theme: &Theme,
        cx: &mut Context<Self>,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        sharp_div()
            .id(id)
            .px(px(SPACE_3))
            .py(px(SPACE_1))
            .bg(if enabled {
                theme_color(theme.status.accent)
            } else {
                theme_color(theme.surfaces.pane)
            })
            .hover(|s| {
                if enabled {
                    s.bg(theme_color(theme.text.accent))
                } else {
                    s.bg(theme_color(theme.surfaces.hover))
                }
            })
            .border_1()
            .border_color(if enabled {
                theme_color(theme.borders.focused)
            } else {
                theme_color(theme.borders.default)
            })
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if enabled {
                theme_color(theme.surfaces.canvas)
            } else {
                theme_color(theme.text.secondary)
            })
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _ev, _window, cx| {
                    on_toggle(this, cx);
                    cx.stop_propagation();
                }),
            )
            .child(if enabled { on_label } else { off_label })
    }
}
