//! Sharp-cornered (0px radius) Vim `z=` Proof Quick-Fix modal.
//!
//! Displays Harper suggestions for the diagnostic under the cursor with
//! instant `1`–`9` numeric selection, `j`/`k` + `Enter`, `i` (Ignore once),
//! `a` (Add to dictionary), and `Esc` to dismiss.

use crate::ui::{
    AppConfigGlobal, AppTheme, MIN_BORDER_TEXT_INSET_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    SPACE_5, sharp_div, theme_color,
};
use ccw_core::proof::{DiagnosticSeverity, IgnoreKey, ProofDiagnostic, ProofSuggestion};
use ccw_core::theme::RgbaColor;
use gpui::{
    Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton,
    SharedString, Styled, Window, div, prelude::*, px, relative,
};
use std::ops::Range;

#[derive(Debug, Clone)]
pub enum ProofQuickFixEvent {
    ApplySuggestion {
        byte_range: Range<usize>,
        suggestion: ProofSuggestion,
    },
    IgnoreOnce(IgnoreKey),
    AddToDictionary(String),
    Dismiss,
}

#[derive(Debug, Clone)]
enum QuickFixItem {
    Suggestion(ProofSuggestion),
    IgnoreOnce,
    AddToDictionary,
}

pub struct ProofQuickFixModal {
    focus_handle: FocusHandle,
    diagnostic: ProofDiagnostic,
    items: Vec<QuickFixItem>,
    selected_index: usize,
}

impl EventEmitter<ProofQuickFixEvent> for ProofQuickFixModal {}

impl ProofQuickFixModal {
    pub fn new(diagnostic: ProofDiagnostic, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);

        let mut items: Vec<QuickFixItem> = diagnostic
            .suggestions
            .iter()
            .take(9)
            .cloned()
            .map(QuickFixItem::Suggestion)
            .collect();
        items.push(QuickFixItem::IgnoreOnce);
        if diagnostic.can_add_to_dictionary {
            items.push(QuickFixItem::AddToDictionary);
        }

        Self {
            focus_handle,
            diagnostic,
            items,
            selected_index: 0,
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.items.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        self.selected_index =
            (self.selected_index as isize + delta).rem_euclid(len as isize) as usize;
    }

    fn execute_item(&self, idx: usize, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(idx) else {
            return;
        };
        match item {
            QuickFixItem::Suggestion(suggestion) => {
                cx.emit(ProofQuickFixEvent::ApplySuggestion {
                    byte_range: self.diagnostic.byte_range.clone(),
                    suggestion: suggestion.clone(),
                });
            }
            QuickFixItem::IgnoreOnce => {
                cx.emit(ProofQuickFixEvent::IgnoreOnce(self.diagnostic.ignore_key()));
            }
            QuickFixItem::AddToDictionary => {
                cx.emit(ProofQuickFixEvent::AddToDictionary(
                    self.diagnostic.offending_text.clone(),
                ));
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if mods.platform {
            return;
        }

        match (key, mods.control, mods.shift) {
            ("escape", _, _) | ("q", false, false) => {
                cx.emit(ProofQuickFixEvent::Dismiss);
            }
            ("j", false, false) | ("down", _, _) | ("n", true, false) => {
                self.move_selection(1);
                cx.notify();
            }
            ("k", false, false) | ("up", _, _) | ("p", true, false) => {
                self.move_selection(-1);
                cx.notify();
            }
            ("enter", _, _) => {
                self.execute_item(self.selected_index, cx);
            }
            ("i", false, false) => {
                cx.emit(ProofQuickFixEvent::IgnoreOnce(self.diagnostic.ignore_key()));
            }
            ("a", false, false) if self.diagnostic.can_add_to_dictionary => {
                cx.emit(ProofQuickFixEvent::AddToDictionary(
                    self.diagnostic.offending_text.clone(),
                ));
            }
            (digit, false, false) if digit.len() == 1 => {
                if let Some(d) = digit.chars().next().and_then(|c| c.to_digit(10))
                    && (1..=9).contains(&d)
                {
                    let idx = (d - 1) as usize;
                    if matches!(self.items.get(idx), Some(QuickFixItem::Suggestion(_))) {
                        self.execute_item(idx, cx);
                        cx.stop_propagation();
                        return;
                    }
                }
                return;
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Focusable for ProofQuickFixModal {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ProofQuickFixModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<AppTheme>().0.clone();
        let mono: SharedString = cx
            .global::<AppConfigGlobal>()
            .0
            .appearance
            .mono_font_family
            .clone()
            .into();

        let accent_token: RgbaColor = match self.diagnostic.severity {
            DiagnosticSeverity::Spelling => theme.proof.spelling,
            DiagnosticSeverity::Grammar => theme.proof.grammar,
            DiagnosticSeverity::Style => theme.proof.style,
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
                    .py(px(SPACE_3))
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
                                    .overflow_hidden()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .child(
                                        sharp_div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme_color(accent_token))
                                            .child(self.diagnostic.kind_label.clone()),
                                    )
                                    .child(
                                        sharp_div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.0))
                                            .text_color(theme_color(theme.text.muted))
                                            .child(format!("“{}”", self.diagnostic.offending_text)),
                                    ),
                            )
                            .child(
                                sharp_div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_size(px(10.0))
                                    .text_color(theme_color(theme.text.muted))
                                    .child("z= quick fix"),
                            ),
                    )
                    .child(
                        sharp_div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(12.0))
                            .text_color(theme_color(theme.text.primary))
                            .child(self.diagnostic.message.clone()),
                    ),
            );

        let mut list = sharp_div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col();
        for (idx, item) in self.items.iter().enumerate() {
            let is_selected = idx == self.selected_index;
            let (hotkey, label, is_action) = match item {
                QuickFixItem::Suggestion(s) => (format!("{}", idx + 1), s.display_label(), false),
                QuickFixItem::IgnoreOnce => ("i".to_string(), "Ignore once".to_string(), true),
                QuickFixItem::AddToDictionary => (
                    "a".to_string(),
                    format!("Add “{}” to dictionary", self.diagnostic.offending_text),
                    true,
                ),
            };

            let mut row = sharp_div()
                .id(("quick-fix-item", idx))
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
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
                .gap(px(SPACE_3))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _ev, _window, cx| {
                        this.execute_item(idx, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    sharp_div()
                        .w(px(SPACE_5))
                        .flex_shrink_0()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme_color(if is_selected {
                            theme.text.accent
                        } else {
                            theme.text.muted
                        }))
                        .child(hotkey),
                )
                .child(
                    sharp_div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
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
                        .child(label),
                );

            if is_action
                && matches!(item, QuickFixItem::IgnoreOnce)
                && !self.diagnostic.suggestions.is_empty()
            {
                row = row
                    .border_t_1()
                    .border_color(theme_color(theme.borders.subtle));
            }
            list = list.child(row);
        }

        let footer = sharp_div()
            .w_full()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(theme_color(theme.borders.subtle))
            .flex()
            .flex_row()
            .justify_between()
            .text_size(px(10.0))
            .text_color(theme_color(theme.text.muted))
            .child("1-9 / Enter apply  •  i ignore  •  Esc cancel");

        let panel = sharp_div()
            .w(px(440.0))
            .max_w_full()
            .p(px(MIN_BORDER_TEXT_INSET_PX))
            .overflow_hidden()
            .bg(theme_color(theme.surfaces.modal))
            .border_1()
            .border_color(theme_color(theme.borders.focused))
            .font_family(mono)
            .line_height(relative(1.3))
            .text_color(theme_color(theme.text.primary))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(list)
            .child(footer);

        div()
            .id("proof-quick-fix-backdrop")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .rounded_none()
            .key_context("ProofQuickFix")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _ev, _window, cx| {
                    cx.emit(ProofQuickFixEvent::Dismiss);
                    cx.stop_propagation();
                }),
            )
            .flex()
            .flex_col()
            .items_center()
            .pt(px(SPACE_4 * 6.0))
            .px(px(SPACE_4))
            .child(panel)
    }
}
