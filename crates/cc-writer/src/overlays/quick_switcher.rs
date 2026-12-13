//! Sharp-cornered (0px radius) Quick-Switcher fuzzy file finder (`Cmd+P` / `:find`)
//! powered by `ccw_core::vault::FuzzyFileFinder` (`nucleo-matcher`).

use crate::ui::{
    AppConfigGlobal, AppTheme, SPACE_1, SPACE_2, SPACE_3, SPACE_4, sharp_div, theme_color,
};
use crate::vault_store::{AppVaultStore, VaultStoreEvent};
use ccw_core::theme::Theme;
use ccw_core::vault::{FuzzyFileFinder, FuzzyFileMatch};
use gpui::{
    Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, ScrollStrategy, SharedString, Styled, UniformListScrollHandle, Window,
    prelude::*, px, uniform_list,
};
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum QuickSwitcherEvent {
    OpenNote { path: PathBuf, new_window: bool },
    Dismiss,
}

pub struct QuickSwitcherModal {
    focus_handle: FocusHandle,
    scroll_handle: UniformListScrollHandle,
    query: String,
    finder: FuzzyFileFinder,
    matches: Vec<FuzzyFileMatch>,
    selected_index: usize,
}

impl EventEmitter<QuickSwitcherEvent> for QuickSwitcherModal {}

impl QuickSwitcherModal {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);

        let store = cx.global::<AppVaultStore>().0.clone();
        cx.subscribe(&store, |this, _store, event, cx| {
            if matches!(
                event,
                VaultStoreEvent::TreeUpdated | VaultStoreEvent::VaultSwitched
            ) {
                this.refresh_matches(cx);
                cx.notify();
            }
        })
        .detach();

        let mut modal = Self {
            focus_handle,
            scroll_handle: UniformListScrollHandle::new(),
            query: String::new(),
            finder: FuzzyFileFinder::new(),
            matches: Vec::new(),
            selected_index: 0,
        };
        modal.refresh_matches(cx);
        modal
    }

    fn refresh_matches(&mut self, cx: &Context<Self>) {
        let notes = &cx.global::<AppVaultStore>().0.read(cx).tree().all_notes;
        self.matches = self.finder.search(notes, &self.query);
        if self.matches.is_empty() || self.selected_index >= self.matches.len() {
            self.selected_index = 0;
        }
        self.scroll_handle
            .scroll_to_item(self.selected_index, ScrollStrategy::Top);
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.matches.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let next = (self.selected_index as isize + delta).rem_euclid(len as isize) as usize;
        self.selected_index = next;
        self.scroll_handle
            .scroll_to_item(self.selected_index, ScrollStrategy::Center);
    }

    fn confirm_selection(&self, new_window: bool, cx: &mut Context<Self>) {
        if let Some(m) = self.matches.get(self.selected_index) {
            cx.emit(QuickSwitcherEvent::OpenNote {
                path: m.abs_path.clone(),
                new_window,
            });
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        // Allow Cmd+Enter to open in a new window, Cmd+Backspace to clear query;
        // let other Cmd shortcuts pass through.
        if mods.platform {
            match key {
                "enter" => {
                    self.confirm_selection(true, cx);
                    cx.stop_propagation();
                }
                "backspace" => {
                    self.query.clear();
                    self.selected_index = 0;
                    self.refresh_matches(cx);
                    cx.notify();
                    cx.stop_propagation();
                }
                "p" => {
                    cx.emit(QuickSwitcherEvent::Dismiss);
                    cx.stop_propagation();
                }
                "j" => {
                    self.move_selection(1);
                    cx.notify();
                    cx.stop_propagation();
                }
                "k" => {
                    self.move_selection(-1);
                    cx.notify();
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }

        match (key, mods.control, mods.shift) {
            ("escape", _, _) => {
                cx.emit(QuickSwitcherEvent::Dismiss);
            }
            ("enter", _, shift) => {
                self.confirm_selection(shift, cx);
            }
            ("down", _, _) | ("n", true, _) => {
                self.move_selection(1);
                cx.notify();
            }
            ("up", _, _) | ("p", true, _) => {
                self.move_selection(-1);
                cx.notify();
            }
            ("u", true, _) => {
                self.query.clear();
                self.selected_index = 0;
                self.refresh_matches(cx);
                cx.notify();
            }
            ("backspace", _, _) => {
                self.query.pop();
                self.selected_index = 0;
                self.refresh_matches(cx);
                cx.notify();
            }
            _ => {
                if mods.control || mods.alt {
                    return;
                }
                if let Some(kc) = event.keystroke.key_char.as_deref() {
                    let mut changed = false;
                    for ch in kc.chars().filter(|c| !c.is_control()) {
                        self.query.push(ch);
                        changed = true;
                    }
                    if changed {
                        self.selected_index = 0;
                        self.refresh_matches(cx);
                        cx.notify();
                    }
                } else if key == "space" {
                    self.query.push(' ');
                    self.selected_index = 0;
                    self.refresh_matches(cx);
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }
}

impl Focusable for QuickSwitcherModal {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for QuickSwitcherModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<AppTheme>().0.clone();
        let mono: SharedString = cx
            .global::<AppConfigGlobal>()
            .0
            .appearance
            .mono_font_family
            .clone()
            .into();

        let store = cx.global::<AppVaultStore>().0.read(cx);
        let vault_name = store
            .active_vault()
            .map(|v| v.name.clone())
            .unwrap_or_else(|| "No Vault".to_string());
        let total_notes = store.tree().all_notes.len();
        let matched_count = self.matches.len();

        // Top search input row.
        let query_display = if self.query.is_empty() {
            sharp_div()
                .flex()
                .flex_row()
                .items_center()
                .child(
                    sharp_div()
                        .w(px(2.0))
                        .h(px(16.0))
                        .bg(theme_color(theme.cursor.insert)),
                )
                .child(
                    sharp_div()
                        .ml(px(SPACE_1))
                        .text_color(theme_color(theme.text.muted))
                        .child("Jump to note…"),
                )
        } else {
            sharp_div()
                .flex()
                .flex_row()
                .items_center()
                .child(
                    sharp_div()
                        .text_color(theme_color(theme.text.primary))
                        .child(self.query.clone()),
                )
                .child(
                    sharp_div()
                        .w(px(2.0))
                        .h(px(16.0))
                        .bg(theme_color(theme.cursor.insert)),
                )
        };

        let input_row = sharp_div()
            .w_full()
            .px(px(SPACE_4))
            .py(px(SPACE_3))
            .border_b_1()
            .border_color(theme_color(theme.borders.default))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(SPACE_3))
            .child(
                sharp_div()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_2))
                    .overflow_hidden()
                    .text_size(px(14.0))
                    .child(
                        sharp_div()
                            .text_color(theme_color(theme.text.accent))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(">"),
                    )
                    .child(query_display),
            )
            .child(
                sharp_div()
                    .text_size(px(11.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(format!("{vault_name} · {matched_count}/{total_notes}")),
            );

        // Virtualized scrollable match list (O(viewport) even for 10,000+ note vaults).
        let results_list = if total_notes == 0 {
            sharp_div()
                .w_full()
                .px(px(SPACE_4))
                .py(px(SPACE_4))
                .text_size(px(12.0))
                .text_color(theme_color(theme.text.muted))
                .child("No Markdown notes found in the active vault. Open the Library (:library) to select or populate a vault.")
        } else if self.matches.is_empty() {
            sharp_div()
                .w_full()
                .px(px(SPACE_4))
                .py(px(SPACE_4))
                .text_size(px(12.0))
                .text_color(theme_color(theme.text.muted))
                .child("No matching notes.")
        } else {
            let row_height = 32.0f32;
            let list_height = ((self.matches.len() as f32) * row_height).min(320.0);
            let match_count = self.matches.len();
            sharp_div()
                .w_full()
                .h(px(list_height))
                .overflow_hidden()
                .child(
                    uniform_list(
                        "quick-switcher-results",
                        match_count,
                        cx.processor(move |this, range: Range<usize>, _window, cx| {
                            let theme = cx.global::<AppTheme>().0.clone();
                            let mut rows = Vec::with_capacity(range.len());
                            for idx in range {
                                let Some(item) = this.matches.get(idx) else {
                                    continue;
                                };
                                let is_selected = idx == this.selected_index;
                                let path = item.abs_path.clone();
                                let row_bg = if is_selected {
                                    theme_color(theme.surfaces.active)
                                } else {
                                    theme_color(theme.surfaces.modal)
                                };
                                rows.push(
                                    sharp_div()
                                        .id(("qs-row", idx))
                                        .w_full()
                                        .h(px(row_height))
                                        .px(px(SPACE_4))
                                        .bg(row_bg)
                                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                        .border_l_2()
                                        .border_color(if is_selected {
                                            theme_color(theme.borders.focused)
                                        } else {
                                            row_bg
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_3))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |this, ev: &MouseDownEvent, _window, cx| {
                                                    this.selected_index = idx;
                                                    cx.emit(QuickSwitcherEvent::OpenNote {
                                                        path: path.clone(),
                                                        new_window: ev.modifiers.platform
                                                            || ev.modifiers.shift,
                                                    });
                                                    cx.stop_propagation();
                                                },
                                            ),
                                        )
                                        .child(render_highlighted_path(
                                            &item.rel_path,
                                            &item.match_indices,
                                            &theme,
                                        )),
                                );
                            }
                            rows
                        }),
                    )
                    .size_full()
                    .track_scroll(self.scroll_handle.clone()),
                )
        };

        // Minimal footer key hint strip.
        let footer = sharp_div()
            .w_full()
            .px(px(SPACE_4))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(theme_color(theme.borders.subtle))
            .bg(theme_color(theme.surfaces.pane))
            .flex()
            .flex_row()
            .justify_between()
            .text_size(px(11.0))
            .text_color(theme_color(theme.text.muted))
            .child("↑↓ / ⌘J⌘K move · ↵ open · ⇧↵ new window")
            .child("Esc close");

        let modal_box = sharp_div()
            .w(px(560.0))
            .bg(theme_color(theme.surfaces.modal))
            .border_1()
            .border_color(theme_color(theme.borders.focused))
            .font_family(mono)
            .key_context("QuickSwitcher")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(input_row)
            .child(results_list)
            .child(footer);

        // Fullscreen transparent click-outside backdrop positioning the modal cleanly in upper-center.
        sharp_div()
            .absolute()
            .inset_0()
            .pt(px(96.0))
            .flex()
            .justify_center()
            .items_start()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _ev, _window, cx| {
                    cx.emit(QuickSwitcherEvent::Dismiss);
                    cx.stop_propagation();
                }),
            )
            .child(modal_box)
    }
}

fn render_highlighted_path(rel_path: &str, match_indices: &[u32], theme: &Theme) -> gpui::Div {
    let highlight_set: HashSet<usize> = match_indices.iter().map(|&i| i as usize).collect();

    // Group contiguous highlighted vs non-highlighted characters into minimal runs.
    let mut row = sharp_div()
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .text_size(px(13.0));

    let last_slash = rel_path.rfind('/');
    let mut current_text = String::new();
    let mut current_highlighted = false;
    let mut current_is_dir = false;
    let mut has_run = false;

    for (char_idx, (byte_idx, ch)) in rel_path.char_indices().enumerate() {
        let is_hl = highlight_set.contains(&char_idx);
        let is_dir = last_slash.is_some_and(|slash| byte_idx <= slash);

        if has_run && (is_hl != current_highlighted || is_dir != current_is_dir) {
            row = push_path_segment(
                row,
                &current_text,
                current_highlighted,
                current_is_dir,
                theme,
            );
            current_text.clear();
        }
        current_highlighted = is_hl;
        current_is_dir = is_dir;
        has_run = true;
        current_text.push(ch);
    }

    if !current_text.is_empty() {
        row = push_path_segment(
            row,
            &current_text,
            current_highlighted,
            current_is_dir,
            theme,
        );
    }

    row
}

fn push_path_segment(
    row: gpui::Div,
    text: &str,
    highlighted: bool,
    is_dir: bool,
    theme: &Theme,
) -> gpui::Div {
    let color = if highlighted {
        theme_color(theme.text.accent)
    } else if is_dir {
        theme_color(theme.text.muted)
    } else {
        theme_color(theme.text.primary)
    };
    let mut seg = sharp_div().text_color(color).child(text.to_string());
    if highlighted {
        seg = seg.font_weight(FontWeight::SEMIBOLD);
    }
    row.child(seg)
}
