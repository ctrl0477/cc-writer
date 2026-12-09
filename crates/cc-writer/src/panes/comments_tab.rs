//! Comments tab implementation for [`crate::panes::tools::ToolsPane`].
//!
//! Renders anchored comments in document order, an inline sharp-cornered composer/editor
//! for creating and editing comments, resolve/unresolve & delete controls, and a dedicated
//! collapsible **Unanchored** section when external edits remove a commented passage.

use crate::panes::tools::{CommentPrompt, ToolsEvent, ToolsPane, truncate_inline};
use crate::ui::{SPACE_1, SPACE_2, SPACE_3, SPACE_4, sharp_div, theme_color};
use ccw_core::theme::Theme;
use ccw_core::vault::{LiveComment, format_archive_timestamp};
use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, MouseButton, Styled, Window, prelude::*, px,
    relative,
};
use std::ops::Range;

/// Adaptive height limits (4px grid) for comment cards and inline comment inputs.
const COMMENT_CARD_MAX_HEIGHT: f32 = 128.0;
const COMMENT_CARD_SELECTED_MAX_HEIGHT: f32 = 224.0;
const COMMENT_BODY_MAX_HEIGHT: f32 = 64.0;
const COMMENT_BODY_SELECTED_MAX_HEIGHT: f32 = 120.0;
const COMMENT_INPUT_MIN_HEIGHT: f32 = 28.0;
const COMMENT_INPUT_MAX_HEIGHT: f32 = 120.0;

impl ToolsPane {
    /// Open the inline composer to add a new comment anchored to `byte_range`.
    pub fn begin_new_comment(
        &mut self,
        byte_range: Range<usize>,
        excerpt: String,
        line_1based: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window);
        self.set_comment_prompt(
            Some(CommentPrompt::New {
                byte_range,
                excerpt,
                line_1based,
                input: String::new(),
            }),
            cx,
        );
    }

    pub(super) fn set_comment_prompt(
        &mut self,
        prompt: Option<CommentPrompt>,
        cx: &mut Context<Self>,
    ) {
        self.comment_prompt = prompt;
        self.pending_g = false;
        self.update_interaction_lock(cx);
        cx.notify();
    }

    /// Ordered visible comment IDs (anchored first, followed by unanchored if not collapsed).
    pub(super) fn visible_comment_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .comments
            .anchored_comments(self.show_resolved_comments)
            .into_iter()
            .map(|c| c.record.id.clone())
            .collect();
        if !self.unanchored_collapsed {
            ids.extend(
                self.comments
                    .unanchored_comments(self.show_resolved_comments)
                    .into_iter()
                    .map(|c| c.record.id.clone()),
            );
        }
        ids
    }

    pub(super) fn clamp_comment_selection(&mut self) {
        if let Some(cur) = self.selected_comment_id.as_deref() {
            let ids = self.visible_comment_ids();
            if !ids.iter().any(|id| id == cur) {
                self.selected_comment_id = None;
            }
        }
    }

    pub(super) fn clear_comment_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected_comment_id.take().is_some() {
            cx.emit(ToolsEvent::SelectedCommentChanged(None));
            cx.notify();
        }
    }

    pub(super) fn selected_comment(&self) -> Option<&LiveComment> {
        let id = self.selected_comment_id.as_deref()?;
        self.comments.get(id)
    }

    pub(super) fn select_comment_by_id(
        &mut self,
        id: String,
        jump_editor: bool,
        focus_editor: bool,
        cx: &mut Context<Self>,
    ) {
        self.selected_comment_id = Some(id.clone());
        if let Some(pos) = self.visible_comment_ids().iter().position(|x| x == &id) {
            self.comments_scroll.scroll_to_item(pos);
        }
        cx.emit(ToolsEvent::SelectedCommentChanged(Some(id.clone())));
        if jump_editor
            && let Some(comment) = self.comments.get(&id)
            && let Some(range) = comment.resolved_range.clone()
        {
            cx.emit(ToolsEvent::JumpToSpan {
                byte_range: range,
                focus_editor,
            });
        }
        cx.notify();
    }

    pub(super) fn move_comment_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let ids = self.visible_comment_ids();
        if ids.is_empty() {
            return;
        }
        let next = match self
            .selected_comment_id
            .as_deref()
            .and_then(|id| ids.iter().position(|x| x == id))
        {
            Some(cur) => (cur as isize + delta).clamp(0, (ids.len() - 1) as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    ids.len() - 1
                }
            }
        };
        let next_id = ids[next].clone();
        self.select_comment_by_id(next_id, true, false, cx);
    }

    pub(super) fn jump_comments_top(&mut self, cx: &mut Context<Self>) {
        let ids = self.visible_comment_ids();
        if let Some(first) = ids.first() {
            self.select_comment_by_id(first.clone(), true, false, cx);
        }
    }

    pub(super) fn jump_comments_bottom(&mut self, cx: &mut Context<Self>) {
        let ids = self.visible_comment_ids();
        if let Some(last) = ids.last() {
            self.select_comment_by_id(last.clone(), true, false, cx);
        }
    }

    pub(super) fn start_edit_selected_comment(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(comment) = self.selected_comment().cloned() else {
            return;
        };
        self.focus_handle.focus(window);
        self.set_comment_prompt(
            Some(CommentPrompt::Edit {
                id: comment.record.id,
                excerpt: truncate_inline(&comment.record.anchor.exact, 48),
                input: comment.record.body,
            }),
            cx,
        );
    }

    pub(super) fn start_delete_selected_comment(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(comment) = self.selected_comment().cloned() else {
            return;
        };
        self.focus_handle.focus(window);
        self.set_comment_prompt(
            Some(CommentPrompt::ConfirmDelete {
                id: comment.record.id,
                excerpt: truncate_inline(&comment.record.anchor.exact, 40),
            }),
            cx,
        );
    }

    pub(super) fn handle_comment_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(prompt) = self.comment_prompt.as_mut() else {
            return false;
        };
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if key == "escape" {
            self.set_comment_prompt(None, cx);
            return true;
        }

        if let CommentPrompt::ConfirmDelete { id, .. } = prompt {
            let id = id.clone();
            match key {
                "enter" | "y" => {
                    self.set_comment_prompt(None, cx);
                    cx.emit(ToolsEvent::DeleteComment(id));
                }
                "n" => {
                    self.set_comment_prompt(None, cx);
                }
                _ => {}
            }
            return true;
        }

        // Cmd+V pastes text directly into the comment composer.
        if mods.platform {
            if key == "v"
                && let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                let input = match prompt {
                    CommentPrompt::New { input, .. } | CommentPrompt::Edit { input, .. } => input,
                    CommentPrompt::ConfirmDelete { .. } => unreachable!(),
                };
                input.push_str(&text);
                cx.notify();
                return true;
            }
            return false;
        }

        match key {
            "enter" if mods.shift => {
                let input = match prompt {
                    CommentPrompt::New { input, .. } | CommentPrompt::Edit { input, .. } => input,
                    CommentPrompt::ConfirmDelete { .. } => unreachable!(),
                };
                input.push('\n');
                cx.notify();
            }
            "enter" => {
                self.commit_comment_prompt(cx);
            }
            "backspace" => {
                let input = match prompt {
                    CommentPrompt::New { input, .. } | CommentPrompt::Edit { input, .. } => input,
                    CommentPrompt::ConfirmDelete { .. } => unreachable!(),
                };
                input.pop();
                cx.notify();
            }
            _ => {
                if !mods.control
                    && let Some(kc) = event.keystroke.key_char.as_deref()
                    && !kc.chars().any(char::is_control)
                {
                    let input = match prompt {
                        CommentPrompt::New { input, .. } | CommentPrompt::Edit { input, .. } => {
                            input
                        }
                        CommentPrompt::ConfirmDelete { .. } => unreachable!(),
                    };
                    input.push_str(kc);
                    cx.notify();
                }
            }
        }
        true
    }

    pub(super) fn commit_comment_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.comment_prompt.clone() else {
            return;
        };
        match prompt {
            CommentPrompt::New {
                byte_range, input, ..
            } => {
                let trimmed = input.trim().to_string();
                if trimmed.is_empty() {
                    self.set_comment_prompt(None, cx);
                    return;
                }
                self.set_comment_prompt(None, cx);
                cx.emit(ToolsEvent::CreateComment {
                    byte_range,
                    body: trimmed,
                });
            }
            CommentPrompt::Edit { id, input, .. } => {
                let trimmed = input.trim().to_string();
                if trimmed.is_empty() {
                    return;
                }
                self.set_comment_prompt(None, cx);
                cx.emit(ToolsEvent::EditComment { id, body: trimmed });
            }
            CommentPrompt::ConfirmDelete { id, .. } => {
                self.set_comment_prompt(None, cx);
                cx.emit(ToolsEvent::DeleteComment(id));
            }
        }
    }

    pub(super) fn handle_comments_tab_key(
        &mut self,
        key: &str,
        shift: bool,
        control: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match (key, shift, control) {
            ("c", false, false) => {
                cx.emit(ToolsEvent::RequestStartComment);
                true
            }
            ("enter", _, _) | ("o", false, false) => {
                if let Some(comment) = self.selected_comment().cloned()
                    && let Some(range) = comment.resolved_range
                {
                    cx.emit(ToolsEvent::JumpToSpan {
                        byte_range: range,
                        focus_editor: true,
                    });
                }
                true
            }
            ("e", false, false) => {
                self.start_edit_selected_comment(window, cx);
                true
            }
            ("r", false, false) => {
                if let Some(id) = self.selected_comment_id.clone() {
                    cx.emit(ToolsEvent::ToggleResolveComment(id));
                }
                true
            }
            ("d", false, false) => {
                self.start_delete_selected_comment(window, cx);
                true
            }
            ("f", false, false) => {
                self.show_resolved_comments = !self.show_resolved_comments;
                self.clamp_comment_selection();
                cx.emit(ToolsEvent::ShowResolvedCommentsChanged(
                    self.show_resolved_comments,
                ));
                cx.emit(ToolsEvent::SelectedCommentChanged(
                    self.selected_comment_id.clone(),
                ));
                cx.notify();
                true
            }
            ("u", false, false) => {
                self.unanchored_collapsed = !self.unanchored_collapsed;
                self.clamp_comment_selection();
                cx.emit(ToolsEvent::SelectedCommentChanged(
                    self.selected_comment_id.clone(),
                ));
                cx.notify();
                true
            }
            _ => false,
        }
    }

    pub(super) fn render_comments_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if !self.doc_has_vault {
            return sharp_div()
                .flex_1()
                .w_full()
                .p(px(SPACE_4))
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    sharp_div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme_color(theme.text.primary))
                        .child("Comments require a vault note"),
                )
                .child(
                    sharp_div()
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.muted))
                        .child(
                            "Open or create a Markdown note inside a vault (:library) to store clean sidecar comments in .ccwriter/comments/.",
                        ),
                )
                .into_any_element();
        }

        let open_n = self.comments.open_count();
        let resolved_n = self.comments.resolved_count();
        let summary = if open_n == 0 && resolved_n == 0 {
            "No comments".to_string()
        } else if resolved_n == 0 {
            if open_n == 1 {
                "1 open".to_string()
            } else {
                format!("{open_n} open")
            }
        } else {
            format!("{open_n} open · {resolved_n} resolved")
        };

        let controls = sharp_div()
            .w_full()
            .flex_shrink_0()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                sharp_div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme_color(if open_n > 0 {
                        theme.text.primary
                    } else {
                        theme.text.secondary
                    }))
                    .child(summary),
            )
            .child(
                sharp_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        sharp_div()
                            .id("comments-toggle-resolved")
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .cursor_pointer()
                            .border_1()
                            .border_color(theme_color(if self.show_resolved_comments {
                                theme.borders.default
                            } else {
                                theme.borders.subtle
                            }))
                            .bg(theme_color(if self.show_resolved_comments {
                                theme.surfaces.active
                            } else {
                                theme.surfaces.pane
                            }))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .text_size(px(10.0))
                            .text_color(theme_color(if self.show_resolved_comments {
                                theme.text.primary
                            } else {
                                theme.text.muted
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, window, cx| {
                                    this.focus_handle.focus(window);
                                    this.show_resolved_comments = !this.show_resolved_comments;
                                    this.clamp_comment_selection();
                                    cx.emit(ToolsEvent::ShowResolvedCommentsChanged(
                                        this.show_resolved_comments,
                                    ));
                                    cx.emit(ToolsEvent::SelectedCommentChanged(
                                        this.selected_comment_id.clone(),
                                    ));
                                    cx.notify();
                                    cx.stop_propagation();
                                }),
                            )
                            .child(if self.show_resolved_comments {
                                "Resolved: On"
                            } else {
                                "Resolved: Off"
                            }),
                    )
                    .child(
                        sharp_div()
                            .id("comments-new-btn")
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .cursor_pointer()
                            .border_1()
                            .border_color(theme_color(theme.borders.focused))
                            .bg(theme_color(theme.surfaces.active))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.primary))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, window, cx| {
                                    this.focus_handle.focus(window);
                                    cx.emit(ToolsEvent::RequestStartComment);
                                    cx.stop_propagation();
                                }),
                            )
                            .child("+ Comment"),
                    ),
            );

        let prompt_el = self.render_comment_prompt(theme, cx);

        let anchored = self.comments.anchored_comments(self.show_resolved_comments);
        let unanchored = self
            .comments
            .unanchored_comments(self.show_resolved_comments);

        let list_body: AnyElement = if anchored.is_empty() && unanchored.is_empty() {
            sharp_div()
                .flex_1()
                .w_full()
                .p(px(SPACE_4))
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    sharp_div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme_color(theme.text.secondary))
                        .child(if resolved_n > 0 && !self.show_resolved_comments {
                            "All comments are resolved"
                        } else {
                            "No comments on this note"
                        }),
                )
                .child(
                    sharp_div()
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.muted))
                        .child(
                            "Select text (or place cursor on a line) and run :comment or click + Comment. Your .md file stays 100% pure Markdown.",
                        ),
                )
                .into_any_element()
        } else {
            let mut list = sharp_div()
                .id("comments-card-list")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&self.comments_scroll)
                .flex()
                .flex_col()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _ev, window, cx| {
                        this.focus_handle.focus(window);
                        this.clear_comment_selection(cx);
                        cx.stop_propagation();
                    }),
                );

            for (idx, comment) in anchored.iter().enumerate() {
                list = list.child(self.render_comment_card(comment, false, idx, theme, cx));
            }

            if !unanchored.is_empty() {
                let caret = if self.unanchored_collapsed {
                    "▸"
                } else {
                    "▾"
                };
                list = list.child(
                    sharp_div()
                        .id("comments-unanchored-header")
                        .w_full()
                        .flex_shrink_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .bg(theme_color(theme.surfaces.canvas))
                        .border_b_1()
                        .border_color(theme_color(theme.borders.subtle))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _ev, window, cx| {
                                this.focus_handle.focus(window);
                                this.unanchored_collapsed = !this.unanchored_collapsed;
                                this.clamp_comment_selection();
                                cx.emit(ToolsEvent::SelectedCommentChanged(
                                    this.selected_comment_id.clone(),
                                ));
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        )
                        .child(
                            sharp_div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme_color(theme.status.warning))
                                .child(format!("{caret} UNANCHORED ({})", unanchored.len())),
                        )
                        .child(
                            sharp_div()
                                .text_size(px(10.0))
                                .text_color(theme_color(theme.text.muted))
                                .child("u"),
                        ),
                );

                if !self.unanchored_collapsed {
                    for (idx, comment) in unanchored.iter().enumerate() {
                        list = list.child(self.render_comment_card(
                            comment,
                            true,
                            10_000 + idx,
                            theme,
                            cx,
                        ));
                    }
                }
            }

            list.into_any_element()
        };

        let footer = sharp_div()
            .w_full()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(theme_color(theme.borders.subtle))
            .text_size(px(10.0))
            .text_color(theme_color(theme.text.muted))
            .child("c new  Enter jump  e edit  r resolve  d del");

        let mut container = sharp_div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(controls);

        if let Some(prompt) = prompt_el {
            container = container.child(prompt);
        }

        container.child(list_body).child(footer).into_any_element()
    }

    fn render_comment_prompt(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.comment_prompt.as_ref()?;
        match prompt {
            CommentPrompt::New {
                excerpt,
                line_1based,
                input,
                ..
            } => {
                let display = if input.is_empty() {
                    "Type comment… (Enter save, Shift+Enter newline, Esc cancel)".to_string()
                } else {
                    format!("{input}▏")
                };
                Some(
                    sharp_div()
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .bg(theme_color(theme.surfaces.canvas))
                        .border_b_1()
                        .border_color(theme_color(theme.borders.focused))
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
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme_color(theme.text.accent))
                                        .child(format!("NEW COMMENT · L{line_1based}")),
                                )
                                .child(
                                    sharp_div()
                                        .text_size(px(10.0))
                                        .text_color(theme_color(theme.text.muted))
                                        .child("Esc cancel"),
                                ),
                        )
                        .child(
                            sharp_div()
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .bg(theme_color(theme.surfaces.pane))
                                .border_l_2()
                                .border_color(theme_color(theme.comments.active_anchor))
                                .text_size(px(10.0))
                                .text_color(theme_color(theme.text.secondary))
                                .child(format!("“{}”", truncate_inline(excerpt, 56))),
                        )
                        .child(
                            sharp_div()
                                .w_full()
                                .min_h(px(COMMENT_INPUT_MIN_HEIGHT))
                                .max_h(px(COMMENT_INPUT_MAX_HEIGHT))
                                .overflow_hidden()
                                .p(px(SPACE_2))
                                .bg(theme_color(theme.surfaces.pane))
                                .border_1()
                                .border_color(theme_color(theme.borders.focused))
                                .text_size(px(11.0))
                                .line_height(relative(1.3))
                                .text_color(theme_color(if input.is_empty() {
                                    theme.text.muted
                                } else {
                                    theme.text.primary
                                }))
                                .child(display),
                        )
                        .child(
                            sharp_div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_end()
                                .gap(px(SPACE_2))
                                .child(
                                    sharp_div()
                                        .id("comment-composer-cancel")
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_1))
                                        .cursor_pointer()
                                        .border_1()
                                        .border_color(theme_color(theme.borders.subtle))
                                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                        .text_size(px(10.0))
                                        .text_color(theme_color(theme.text.secondary))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _ev, _window, cx| {
                                                this.set_comment_prompt(None, cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child("Cancel"),
                                )
                                .child(
                                    sharp_div()
                                        .id("comment-composer-save")
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_1))
                                        .cursor_pointer()
                                        .border_1()
                                        .border_color(theme_color(theme.borders.focused))
                                        .bg(theme_color(theme.surfaces.active))
                                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme_color(theme.text.primary))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _ev, _window, cx| {
                                                this.commit_comment_prompt(cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child("Save (Enter)"),
                                ),
                        )
                        .into_any_element(),
                )
            }
            CommentPrompt::Edit { excerpt, input, .. } => Some(
                sharp_div()
                    .w_full()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_b_1()
                    .border_color(theme_color(theme.borders.focused))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        sharp_div()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.accent))
                            .child(format!("EDIT COMMENT · “{}”", truncate_inline(excerpt, 36))),
                    )
                    .child(
                        sharp_div()
                            .w_full()
                            .min_h(px(COMMENT_INPUT_MIN_HEIGHT))
                            .max_h(px(COMMENT_INPUT_MAX_HEIGHT))
                            .overflow_hidden()
                            .p(px(SPACE_2))
                            .bg(theme_color(theme.surfaces.pane))
                            .border_1()
                            .border_color(theme_color(theme.borders.focused))
                            .text_size(px(11.0))
                            .line_height(relative(1.3))
                            .text_color(theme_color(theme.text.primary))
                            .child(format!("{input}▏")),
                    )
                    .child(
                        sharp_div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(SPACE_2))
                            .child(
                                sharp_div()
                                    .id("comment-edit-cancel")
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(theme_color(theme.borders.subtle))
                                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                    .text_size(px(10.0))
                                    .text_color(theme_color(theme.text.secondary))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.set_comment_prompt(None, cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Cancel"),
                            )
                            .child(
                                sharp_div()
                                    .id("comment-edit-save")
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(theme_color(theme.borders.focused))
                                    .bg(theme_color(theme.surfaces.active))
                                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme_color(theme.text.primary))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.commit_comment_prompt(cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Update (Enter)"),
                            ),
                    )
                    .into_any_element(),
            ),
            CommentPrompt::ConfirmDelete { excerpt, .. } => Some(
                sharp_div()
                    .w_full()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(theme_color(theme.surfaces.canvas))
                    .border_b_1()
                    .border_color(theme_color(theme.status.error))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        sharp_div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.status.error))
                            .child(format!("Delete comment on “{excerpt}”?")),
                    )
                    .child(
                        sharp_div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(SPACE_2))
                            .child(
                                sharp_div()
                                    .id("comment-del-cancel")
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(theme_color(theme.borders.subtle))
                                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                    .text_size(px(10.0))
                                    .text_color(theme_color(theme.text.secondary))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.set_comment_prompt(None, cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Cancel (n)"),
                            )
                            .child(
                                sharp_div()
                                    .id("comment-del-confirm")
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(theme_color(theme.status.error))
                                    .bg(theme_color(theme.surfaces.active))
                                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme_color(theme.status.error))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.commit_comment_prompt(cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Delete (y)"),
                            ),
                    )
                    .into_any_element(),
            ),
        }
    }

    fn render_comment_card(
        &self,
        comment: &LiveComment,
        is_unanchored: bool,
        card_idx: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = comment.record.id.clone();
        let is_selected = self.selected_comment_id.as_deref() == Some(id.as_str());
        let resolved = comment.record.resolved;

        let accent_bar_color = if is_unanchored {
            theme.status.warning
        } else if resolved {
            theme.status.success
        } else if is_selected {
            theme.borders.focused
        } else {
            theme.comments.active_anchor
        };

        let meta_badge = if is_unanchored {
            "Unanchored".to_string()
        } else if let Some(line) = comment.line {
            format!("L{}", line + 1)
        } else {
            String::new()
        };

        let timestamp = format_archive_timestamp(&comment.record.updated_at);

        let mut inner = sharp_div()
            .flex_1()
            .min_w_0()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .line_height(relative(1.3))
            // Header row: quoted passage + line/status.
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
                            .overflow_x_hidden()
                            .whitespace_nowrap()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(if resolved {
                                theme.text.muted
                            } else {
                                theme.text.secondary
                            }))
                            .child(format!(
                                "“{}”",
                                truncate_inline(&comment.record.anchor.exact, 34)
                            )),
                    )
                    .child(
                        sharp_div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(px(10.0))
                            .text_color(theme_color(if is_unanchored {
                                theme.status.warning
                            } else if resolved {
                                theme.status.success
                            } else {
                                theme.text.muted
                            }))
                            .child(if resolved {
                                format!("✓ {meta_badge}")
                            } else {
                                meta_badge
                            }),
                    ),
            )
            // Comment body text (adapts tightly to text height up to a vertical cap).
            .child(if is_selected {
                sharp_div()
                    .id(("comment-body", card_idx))
                    .w_full()
                    .min_w_0()
                    .max_h(px(COMMENT_BODY_SELECTED_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .text_size(px(11.0))
                    .line_height(relative(1.3))
                    .text_color(theme_color(if resolved {
                        theme.text.muted
                    } else {
                        theme.text.primary
                    }))
                    .child(comment.record.body.clone())
                    .into_any_element()
            } else {
                sharp_div()
                    .w_full()
                    .min_w_0()
                    .max_h(px(COMMENT_BODY_MAX_HEIGHT))
                    .overflow_hidden()
                    .text_size(px(11.0))
                    .line_height(relative(1.3))
                    .text_color(theme_color(if resolved {
                        theme.text.muted
                    } else {
                        theme.text.primary
                    }))
                    .child(comment.record.body.clone())
                    .into_any_element()
            });

        if is_selected {
            inner = inner.child(
                sharp_div()
                    .text_size(px(9.0))
                    .line_height(relative(1.2))
                    .text_color(theme_color(theme.text.muted))
                    .child(timestamp),
            );
            let id_edit = id.clone();
            let id_resolve = id.clone();
            let id_delete = id.clone();
            let excerpt_edit = truncate_inline(&comment.record.anchor.exact, 48);
            let body_edit = comment.record.body.clone();
            let excerpt_del = truncate_inline(&comment.record.anchor.exact, 40);
            let jump_range = comment.resolved_range.clone();

            let mut actions = sharp_div()
                .w_full()
                .pt(px(SPACE_1))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_1));

            if let Some(range) = jump_range {
                actions = actions.child(
                    sharp_div()
                        .id(("comment-jump", card_idx))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .cursor_pointer()
                        .bg(theme_color(theme.surfaces.canvas))
                        .border_1()
                        .border_color(theme_color(theme.borders.default))
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .text_size(px(10.0))
                        .text_color(theme_color(theme.text.primary))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_this, _ev, _window, cx| {
                                cx.emit(ToolsEvent::JumpToSpan {
                                    byte_range: range.clone(),
                                    focus_editor: true,
                                });
                                cx.stop_propagation();
                            }),
                        )
                        .child("Jump"),
                );
            }

            actions = actions
                .child(
                    sharp_div()
                        .id(("comment-edit", card_idx))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .cursor_pointer()
                        .bg(theme_color(theme.surfaces.pane))
                        .border_1()
                        .border_color(theme_color(theme.borders.subtle))
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .text_size(px(10.0))
                        .text_color(theme_color(theme.text.secondary))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, window, cx| {
                                this.focus_handle.focus(window);
                                this.set_comment_prompt(
                                    Some(CommentPrompt::Edit {
                                        id: id_edit.clone(),
                                        excerpt: excerpt_edit.clone(),
                                        input: body_edit.clone(),
                                    }),
                                    cx,
                                );
                                cx.stop_propagation();
                            }),
                        )
                        .child("Edit (e)"),
                )
                .child(
                    sharp_div()
                        .id(("comment-resolve", card_idx))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .cursor_pointer()
                        .bg(theme_color(theme.surfaces.pane))
                        .border_1()
                        .border_color(theme_color(theme.borders.subtle))
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .text_size(px(10.0))
                        .text_color(theme_color(if resolved {
                            theme.text.accent
                        } else {
                            theme.status.success
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_this, _ev, _window, cx| {
                                cx.emit(ToolsEvent::ToggleResolveComment(id_resolve.clone()));
                                cx.stop_propagation();
                            }),
                        )
                        .child(if resolved {
                            "Reopen (r)"
                        } else {
                            "Resolve (r)"
                        }),
                )
                .child(
                    sharp_div()
                        .id(("comment-delete", card_idx))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .cursor_pointer()
                        .bg(theme_color(theme.surfaces.pane))
                        .border_1()
                        .border_color(theme_color(theme.borders.subtle))
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .text_size(px(10.0))
                        .text_color(theme_color(theme.status.error))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, window, cx| {
                                this.focus_handle.focus(window);
                                this.set_comment_prompt(
                                    Some(CommentPrompt::ConfirmDelete {
                                        id: id_delete.clone(),
                                        excerpt: excerpt_del.clone(),
                                    }),
                                    cx,
                                );
                                cx.stop_propagation();
                            }),
                        )
                        .child("Del (d)"),
                );

            inner = inner.child(actions);
        }

        let click_id = id;
        sharp_div()
            .id(("comment-card", card_idx))
            .w_full()
            .flex_shrink_0()
            .max_h(px(if is_selected {
                COMMENT_CARD_SELECTED_MAX_HEIGHT
            } else {
                COMMENT_CARD_MAX_HEIGHT
            }))
            .overflow_hidden()
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .bg(theme_color(if is_selected {
                theme.surfaces.active
            } else {
                theme.surfaces.pane
            }))
            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
            .cursor_pointer()
            .flex()
            .flex_row()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _ev, window, cx| {
                    this.focus_handle.focus(window);
                    if this.selected_comment_id.as_deref() == Some(click_id.as_str()) {
                        this.clear_comment_selection(cx);
                    } else {
                        this.select_comment_by_id(click_id.clone(), !is_unanchored, false, cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .child(sharp_div().w(px(2.0)).bg(theme_color(accent_bar_color)))
            .child(inner)
            .into_any_element()
    }
}
