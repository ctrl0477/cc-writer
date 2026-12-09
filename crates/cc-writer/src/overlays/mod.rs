//! Sharp-cornered (0px radius) transient bottom overlay for Vim Ex commands (`:`),
//! incremental search (`/` / `?`), interactive substitution prompts, pending key
//! sequences, and brief mode-change / status notices, plus the Quick-Switcher modal.
//!
//! Renders nothing during steady-state writing (zero persistent chrome).

pub mod proof_hover;
pub mod proof_quick_fix;
pub mod quick_switcher;

use crate::ui::{SPACE_1, SPACE_2, SPACE_3, SPACE_4, sharp_div, theme_color};
use ccw_core::theme::Theme;
use ccw_core::vim::{MessageSeverity, OverlaySnapshot, StatusMessage, VimMode};
use gpui::{AnyElement, FontWeight, SharedString, Styled, div, prelude::*, px};

/// Transient notice displayed briefly on mode changes or command feedback,
/// then automatically hidden after `config.editor.mode_overlay_hide_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransientNotice {
    ModeChange(VimMode),
    Status(StatusMessage),
}

/// Render the transient bottom overlay if active, or `None` when completely hidden.
pub fn render_transient_overlay(
    active_snapshot: Option<&OverlaySnapshot>,
    transient_notice: Option<&TransientNotice>,
    theme: &Theme,
    mono_font: &str,
    prose_width_px: f32,
) -> Option<AnyElement> {
    let mono: SharedString = mono_font.to_string().into();

    let bar_content: AnyElement = if let Some(snapshot) = active_snapshot {
        match snapshot {
            OverlaySnapshot::CommandLine {
                prefix,
                text,
                cursor_byte,
                match_counter,
                suggestions,
                selected_suggestion,
            } => {
                let split = (*cursor_byte).min(text.len());
                let (before, after) = if text.is_char_boundary(split) {
                    (&text[..split], &text[split..])
                } else {
                    (text.as_str(), "")
                };

                let mut row = sharp_div()
                    .w(px(prose_width_px))
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(theme_color(theme.surfaces.overlay))
                    .border_1()
                    .border_color(theme_color(theme.borders.focused))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_3))
                    .font_family(mono.clone())
                    .text_size(px(14.0))
                    .child(
                        sharp_div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                sharp_div()
                                    .text_color(theme_color(theme.text.accent))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .mr(px(SPACE_1))
                                    .child(prefix.to_string()),
                            )
                            .child(
                                sharp_div()
                                    .text_color(theme_color(theme.text.primary))
                                    .child(before.to_string()),
                            )
                            .child(
                                sharp_div()
                                    .w(px(2.0))
                                    .h(px(16.0))
                                    .bg(theme_color(theme.cursor.normal)),
                            )
                            .child(
                                sharp_div()
                                    .text_color(theme_color(theme.text.primary))
                                    .child(after.to_string()),
                            ),
                    );

                if let Some((cur, total)) = match_counter {
                    let count_color = if *total == 0 {
                        theme_color(theme.status.error)
                    } else {
                        theme_color(theme.text.secondary)
                    };
                    row = row.child(
                        sharp_div()
                            .text_color(count_color)
                            .text_size(px(12.0))
                            .child(format!("[{cur}/{total}]")),
                    );
                } else if !suggestions.is_empty() {
                    let hint = match selected_suggestion {
                        Some(idx) => format!("Tab {}/{}", idx + 1, suggestions.len()),
                        None => format!("Tab ({})", suggestions.len()),
                    };
                    row = row.child(
                        sharp_div()
                            .flex_shrink_0()
                            .text_color(theme_color(theme.text.muted))
                            .text_size(px(11.0))
                            .child(hint),
                    );
                }

                if suggestions.is_empty() {
                    row.into_any_element()
                } else {
                    const MAX_VISIBLE: usize = 8;
                    let total = suggestions.len();
                    let active = selected_suggestion
                        .unwrap_or(0)
                        .min(total.saturating_sub(1));
                    let start = if total <= MAX_VISIBLE {
                        0
                    } else if active >= MAX_VISIBLE {
                        (active + 1 - MAX_VISIBLE).min(total - MAX_VISIBLE)
                    } else {
                        0
                    };
                    let end = (start + MAX_VISIBLE).min(total);

                    let mut list = sharp_div()
                        .w(px(prose_width_px))
                        .bg(theme_color(theme.surfaces.overlay))
                        .border_t_1()
                        .border_l_1()
                        .border_r_1()
                        .border_color(theme_color(theme.borders.default))
                        .flex()
                        .flex_col()
                        .font_family(mono);

                    for (idx, item) in suggestions.iter().enumerate().take(end).skip(start) {
                        let is_selected = *selected_suggestion == Some(idx);
                        let mut item_row = sharp_div()
                            .w_full()
                            .px(px(SPACE_3))
                            .py(px(SPACE_1))
                            .bg(if is_selected {
                                theme_color(theme.surfaces.active)
                            } else {
                                theme_color(theme.surfaces.overlay)
                            })
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_3));

                        let mut left = sharp_div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_2))
                            .overflow_hidden();

                        if is_selected {
                            left = left.child(
                                sharp_div()
                                    .w(px(2.0))
                                    .h(px(14.0))
                                    .bg(theme_color(theme.cursor.normal)),
                            );
                        }

                        left = left.child(
                            sharp_div()
                                .text_size(px(13.0))
                                .font_weight(if is_selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_selected {
                                    theme_color(theme.text.accent)
                                } else {
                                    theme_color(theme.text.primary)
                                })
                                .child(item.label.clone()),
                        );

                        if !item.detail.is_empty() {
                            left = left.child(
                                sharp_div()
                                    .text_size(px(11.0))
                                    .text_color(theme_color(theme.text.muted))
                                    .child(item.detail.clone()),
                            );
                        }

                        item_row = item_row.child(left).child(
                            sharp_div()
                                .flex_shrink_0()
                                .text_size(px(12.0))
                                .text_color(theme_color(theme.text.secondary))
                                .child(item.description.clone()),
                        );

                        list = list.child(item_row);
                    }

                    sharp_div()
                        .flex()
                        .flex_col()
                        .child(list)
                        .child(row)
                        .into_any_element()
                }
            }
            OverlaySnapshot::ConfirmSubstitute { prompt } => sharp_div()
                .w(px(prose_width_px))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .bg(theme_color(theme.surfaces.overlay))
                .border_1()
                .border_color(theme_color(theme.borders.focused))
                .flex()
                .flex_row()
                .items_center()
                .font_family(mono)
                .text_size(px(13.0))
                .text_color(theme_color(theme.text.primary))
                .child(prompt.clone())
                .into_any_element(),
            OverlaySnapshot::PendingKeys {
                mode_label,
                pending,
            } => sharp_div()
                .px(px(SPACE_3))
                .py(px(SPACE_1))
                .bg(theme_color(theme.surfaces.overlay))
                .border_1()
                .border_color(theme_color(theme.borders.default))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_3))
                .font_family(mono)
                .text_size(px(12.0))
                .child(
                    sharp_div()
                        .text_color(theme_color(theme.text.secondary))
                        .child(*mode_label),
                )
                .child(
                    sharp_div()
                        .text_color(theme_color(theme.text.accent))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(pending.clone()),
                )
                .into_any_element(),
        }
    } else {
        let notice = transient_notice?;
        match notice {
            TransientNotice::ModeChange(mode) => {
                let accent = match mode {
                    VimMode::Insert => theme.cursor.insert,
                    VimMode::Visual(_) => theme.cursor.visual,
                    VimMode::Replace => theme.cursor.replace,
                    _ => theme.cursor.normal,
                };
                sharp_div()
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.overlay))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_2))
                    .font_family(mono)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme_color(theme.text.primary))
                    .child(
                        sharp_div()
                            .w(px(SPACE_1))
                            .h(px(16.0))
                            .bg(theme_color(accent)),
                    )
                    .child(mode.banner_label())
                    .into_any_element()
            }
            TransientNotice::Status(msg) => {
                let (border_c, text_c) = match msg.severity {
                    MessageSeverity::Info => (theme.borders.default, theme.text.primary),
                    MessageSeverity::Error => (theme.status.error, theme.status.error),
                };
                sharp_div()
                    .max_w(px(prose_width_px))
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(theme_color(theme.surfaces.overlay))
                    .border_1()
                    .border_color(theme_color(border_c))
                    .font_family(mono)
                    .text_size(px(12.0))
                    .text_color(theme_color(text_c))
                    .child(msg.text.clone())
                    .into_any_element()
            }
        }
    };

    Some(
        div()
            .absolute()
            .bottom(px(SPACE_4))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .rounded_none()
            .child(bar_content)
            .into_any_element(),
    )
}
