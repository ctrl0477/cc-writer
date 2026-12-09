//! Sharp-cornered (0px radius) inline Hover Proofing Popover.
//!
//! Inspired by Zed's inline diagnostic hover popover: floats directly above (or below)
//! an underlined spelling/grammar/style span so the user can accept a suggestion,
//! ignore once, or add to dictionary via mouse click OR via `Option` (`Alt`) + key presses
//! (`1`–`6`, `Enter`, `j`/`k`/`↑`/`↓`, `i`, `a`, `Esc`) without opening the Right Tools pane
//! or interrupting writing flow.

use crate::ui::{
    MIN_BORDER_TEXT_INSET_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_5, sharp_div, theme_color,
};
use ccw_core::proof::{DiagnosticSeverity, IgnoreKey, ProofDiagnostic, ProofSuggestion};
use ccw_core::theme::{RgbaColor, Theme};
use gpui::{
    AnyElement, App, Bounds, FontWeight, MouseButton, Pixels, SharedString, Size, Styled, Window,
    prelude::*, px, relative,
};
use std::ops::Range;

/// Maximum suggestions shown in the compact inline hover popover.
pub const MAX_HOVER_SUGGESTIONS: usize = 6;
/// Fixed width of the inline hover popover (aligned to the 4px grid).
pub const HOVER_POPOVER_WIDTH_PX: f32 = 360.0;
/// Delay before auto-showing the hover popover on pointer rest (ms).
pub const HOVER_SHOW_DELAY_MS: u64 = 280;
/// Grace delay before hiding the hover popover after pointer leaves both word and popover (ms).
pub const HOVER_HIDE_DELAY_MS: u64 = 200;

#[derive(Debug, Clone)]
pub enum HoverProofItem {
    Suggestion(ProofSuggestion),
    IgnoreOnce,
    AddToDictionary,
}

#[derive(Debug, Clone)]
pub enum HoverProofAction {
    ApplySuggestion {
        byte_range: Range<usize>,
        suggestion: ProofSuggestion,
    },
    IgnoreOnce(IgnoreKey),
    AddToDictionary(String),
}

#[derive(Debug, Clone)]
pub struct HoverProofPopoverState {
    pub diagnostic: ProofDiagnostic,
    pub anchor_rect: Bounds<Pixels>,
    pub items: Vec<HoverProofItem>,
    pub selected_index: usize,
    /// When true (activated via `Option`/`Alt` at the text cursor), keyboard quick-actions
    /// are live and keycap badges + active row highlight are emphasized.
    pub keyboard_armed: bool,
    /// True when opened via `Option`/`Alt` at the text cursor (so pointer leave won't auto-hide it).
    pub opened_by_cursor: bool,
    /// True while the mouse pointer is inside the popover bounds.
    pub pointer_in_popover: bool,
}

impl HoverProofPopoverState {
    pub fn new(
        diagnostic: ProofDiagnostic,
        anchor_rect: Bounds<Pixels>,
        keyboard_armed: bool,
        opened_by_cursor: bool,
    ) -> Self {
        let mut items: Vec<HoverProofItem> = diagnostic
            .suggestions
            .iter()
            .take(MAX_HOVER_SUGGESTIONS)
            .cloned()
            .map(HoverProofItem::Suggestion)
            .collect();
        items.push(HoverProofItem::IgnoreOnce);
        if diagnostic.can_add_to_dictionary {
            items.push(HoverProofItem::AddToDictionary);
        }

        Self {
            diagnostic,
            anchor_rect,
            items,
            selected_index: 0,
            keyboard_armed,
            opened_by_cursor,
            pointer_in_popover: false,
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.items.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        self.selected_index =
            (self.selected_index as isize + delta).rem_euclid(len as isize) as usize;
    }

    pub fn action_for_index(&self, idx: usize) -> Option<HoverProofAction> {
        let item = self.items.get(idx)?;
        Some(match item {
            HoverProofItem::Suggestion(suggestion) => HoverProofAction::ApplySuggestion {
                byte_range: self.diagnostic.byte_range.clone(),
                suggestion: suggestion.clone(),
            },
            HoverProofItem::IgnoreOnce => {
                HoverProofAction::IgnoreOnce(self.diagnostic.ignore_key())
            }
            HoverProofItem::AddToDictionary => {
                HoverProofAction::AddToDictionary(self.diagnostic.offending_text.clone())
            }
        })
    }

    pub fn suggestion_action(&self, one_based_digit: usize) -> Option<HoverProofAction> {
        let idx = one_based_digit.checked_sub(1)?;
        match self.items.get(idx) {
            Some(HoverProofItem::Suggestion(_)) => self.action_for_index(idx),
            _ => None,
        }
    }

    /// Estimate rendered height in pixels to decide above-vs-below anchor placement.
    pub fn estimated_height_px(&self) -> f32 {
        // Header (title + wrapped 1-2 line message) + suggestion rows + footer actions.
        let message_lines = ((self.diagnostic.message.len() as f32) / 42.0)
            .ceil()
            .clamp(1.0, 6.0);
        let header_h = 34.0 + message_lines * 16.0;
        let rows_h = (self.items.len() as f32) * 28.0;
        header_h + rows_h + 12.0
    }

    /// Compute sharp window-space `(left, top)` coordinates anchored to `anchor_rect`,
    /// preferring placement directly above the underlined word and flipping below if needed.
    pub fn compute_origin(
        &self,
        viewport: Size<Pixels>,
        left_inset: f32,
        right_inset: f32,
    ) -> (f32, f32) {
        let vp_w = f32::from(viewport.width).max(1.0);
        let vp_h = f32::from(viewport.height).max(1.0);
        let est_h = self.estimated_height_px();
        let margin = SPACE_2;
        let gap = SPACE_1;

        let anchor_x = f32::from(self.anchor_rect.origin.x);
        let anchor_y = f32::from(self.anchor_rect.origin.y);
        let anchor_h = f32::from(self.anchor_rect.size.height);

        let min_x = left_inset + margin;
        let max_x = (vp_w - right_inset - HOVER_POPOVER_WIDTH_PX - margin).max(min_x);
        let left = anchor_x.clamp(min_x, max_x);

        let above_y = anchor_y - est_h - gap;
        let below_y = anchor_y + anchor_h + gap;
        let top = if above_y >= margin {
            above_y
        } else if below_y + est_h <= vp_h - margin {
            below_y
        } else {
            // Pick whichever side has more room, clamped to viewport.
            if anchor_y >= vp_h - (anchor_y + anchor_h) {
                margin
            } else {
                (vp_h - est_h - margin).max(margin)
            }
        };

        (left.round(), top.round())
    }
}

/// Layout and theme parameters for rendering [`render_proof_hover_popover`].
pub struct HoverPopoverRenderContext<'a> {
    pub viewport: Size<Pixels>,
    pub left_inset: f32,
    pub right_inset: f32,
    pub theme: &'a Theme,
    pub mono_font: &'a str,
}

/// Render the floating sharp-cornered inline hover proofing popover.
pub fn render_proof_hover_popover<FHover, FAction>(
    state: &HoverProofPopoverState,
    render_ctx: HoverPopoverRenderContext<'_>,
    on_hover_change: FHover,
    on_action: FAction,
) -> AnyElement
where
    FHover: Fn(&bool, &mut Window, &mut App) + 'static,
    FAction: Fn(HoverProofAction, &mut Window, &mut App) + Clone + 'static,
{
    let HoverPopoverRenderContext {
        viewport,
        left_inset,
        right_inset,
        theme,
        mono_font,
    } = render_ctx;
    let mono: SharedString = mono_font.to_string().into();
    let accent_token: RgbaColor = match state.diagnostic.severity {
        DiagnosticSeverity::Spelling => theme.proof.spelling,
        DiagnosticSeverity::Grammar => theme.proof.grammar,
        DiagnosticSeverity::Style => theme.proof.style,
    };

    let (left, top) = state.compute_origin(viewport, left_inset, right_inset);
    let armed = state.keyboard_armed;

    let hint_text = if armed {
        if state.diagnostic.can_add_to_dictionary {
            "1-6 · ↵ · i · a · Esc"
        } else {
            "1-6 · ↵ · i · Esc"
        }
    } else {
        "Click to apply"
    };

    let header = sharp_div()
        .w_full()
        .min_w_0()
        .border_b_1()
        .border_color(theme_color(theme.borders.subtle))
        .flex()
        .flex_row()
        .child(
            sharp_div()
                .w(px(SPACE_1))
                .flex_shrink_0()
                .bg(theme_color(accent_token)),
        )
        .child(
            sharp_div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    sharp_div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            sharp_div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(SPACE_2))
                                .overflow_hidden()
                                .child(
                                    sharp_div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme_color(accent_token))
                                        .child(state.diagnostic.kind_label.clone()),
                                )
                                .child(
                                    sharp_div()
                                        .flex_1()
                                        .min_w_0()
                                        .pr(px(MIN_BORDER_TEXT_INSET_PX))
                                        .text_size(px(11.0))
                                        .text_color(theme_color(theme.text.muted))
                                        .truncate()
                                        .child(format!("“{}”", state.diagnostic.offending_text)),
                                ),
                        )
                        .child(
                            sharp_div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_size(px(10.0))
                                .font_weight(if armed {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(theme_color(if armed {
                                    theme.text.accent
                                } else {
                                    theme.text.muted
                                }))
                                .child(hint_text),
                        ),
                )
                .child(
                    sharp_div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(12.0))
                        .text_color(theme_color(theme.text.primary))
                        .child(state.diagnostic.message.clone()),
                ),
        );

    let mut list = sharp_div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .flex_col();
    let has_suggestions = !state.diagnostic.suggestions.is_empty();

    for (idx, item) in state.items.iter().enumerate() {
        let is_selected = armed && idx == state.selected_index;
        let (hotkey, label, is_action) = match item {
            HoverProofItem::Suggestion(s) => (format!("{}", idx + 1), s.display_label(), false),
            HoverProofItem::IgnoreOnce => ("i".to_string(), "Ignore once".to_string(), true),
            HoverProofItem::AddToDictionary => (
                "a".to_string(),
                format!("Add “{}” to dictionary", state.diagnostic.offending_text),
                true,
            ),
        };

        let Some(action) = state.action_for_index(idx) else {
            continue;
        };
        let on_action_click = on_action.clone();

        let mut row = sharp_div()
            .id(("proof-hover-item", idx))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(SPACE_3))
            .py(px(SPACE_1 + 2.0))
            .cursor_pointer()
            .bg(if is_selected {
                theme_color(theme.surfaces.active)
            } else {
                theme_color(theme.surfaces.modal)
            })
            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_2))
            .on_mouse_down(MouseButton::Left, move |_ev, window, cx| {
                on_action_click(action.clone(), window, cx);
                cx.stop_propagation();
            })
            .child(
                sharp_div()
                    .w(px(SPACE_5))
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .font_weight(if armed {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(theme_color(if is_selected {
                        theme.text.accent
                    } else if armed {
                        theme.text.secondary
                    } else {
                        theme.text.muted
                    }))
                    .child(hotkey),
            )
            .child(
                sharp_div()
                    .flex_1()
                    .min_w_0()
                    .pr(px(MIN_BORDER_TEXT_INSET_PX))
                    .text_size(px(12.0))
                    .font_weight(if !is_action && is_selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(theme_color(if is_action {
                        theme.text.secondary
                    } else {
                        theme.text.primary
                    }))
                    .truncate()
                    .child(label),
            );

        if is_action && matches!(item, HoverProofItem::IgnoreOnce) && has_suggestions {
            row = row
                .border_t_1()
                .border_color(theme_color(theme.borders.subtle));
        }

        list = list.child(row);
    }

    sharp_div()
        .id("proof-hover-popover")
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(HOVER_POPOVER_WIDTH_PX))
        .p(px(MIN_BORDER_TEXT_INSET_PX))
        .overflow_hidden()
        .bg(theme_color(theme.surfaces.modal))
        .border_1()
        .border_color(theme_color(if armed {
            theme.borders.focused
        } else {
            theme.borders.default
        }))
        .font_family(mono)
        .line_height(relative(1.3))
        .flex()
        .flex_col()
        .on_hover(on_hover_change)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(header)
        .child(list)
        .into_any_element()
}
