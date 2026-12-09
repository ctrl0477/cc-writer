//! Archive tab implementation for [`crate::panes::tools::ToolsPane`].
//!
//! Displays two cleanly separated sections — **Document Snapshots** (whole-file `.md`
//! copies) and **Selection Archives** (individual `.md` snippet files) — with sub-filter,
//! inline plain-Markdown preview drawer, Clone to New File, Restore/Overwrite (with undo
//! checkpoint and optional pre-restore safety snapshot), Insert at Cursor, Copy, Rename
//! Label, and Delete.

use crate::panes::tools::{
    ArchiveFilter, ArchivePreview, ArchivePrompt, ToolsEvent, ToolsPane, truncate_inline,
};
use crate::ui::{SPACE_1, SPACE_2, SPACE_3, SPACE_4, sharp_div, theme_color};
use ccw_core::theme::Theme;
use ccw_core::vault::{
    FileSnapshotEntry, SnippetArchiveEntry, format_archive_timestamp, suggested_clone_name,
};
use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, MouseButton, Styled, Window, prelude::*, px,
    relative,
};

/// Adaptive height limits (4px grid) for archive cards and preview drawer.
const ARCHIVE_CARD_MAX_HEIGHT: f32 = 128.0;
const ARCHIVE_CARD_SELECTED_MAX_HEIGHT: f32 = 208.0;
const ARCHIVE_EXCERPT_MAX_HEIGHT: f32 = 44.0;
const ARCHIVE_PREVIEW_MAX_HEIGHT: f32 = 220.0;
const ARCHIVE_PREVIEW_BODY_MAX_HEIGHT: f32 = 184.0;

impl ToolsPane {
    pub fn set_archive_preview(&mut self, preview: Option<ArchivePreview>, cx: &mut Context<Self>) {
        self.archive_preview = preview;
        self.update_interaction_lock(cx);
        cx.notify();
    }

    pub(super) fn set_archive_prompt(
        &mut self,
        prompt: Option<ArchivePrompt>,
        cx: &mut Context<Self>,
    ) {
        self.archive_prompt = prompt;
        self.pending_g = false;
        self.update_interaction_lock(cx);
        cx.notify();
    }

    /// Ordered visible archive items as `(is_snapshot, id)`.
    pub(super) fn visible_archive_items(&self) -> Vec<(bool, String)> {
        let mut items = Vec::new();
        if matches!(
            self.archive_filter,
            ArchiveFilter::All | ArchiveFilter::Snapshots
        ) {
            for s in &self.archive_index.snapshots {
                items.push((true, s.id.clone()));
            }
        }
        if matches!(
            self.archive_filter,
            ArchiveFilter::All | ArchiveFilter::Snippets
        ) {
            for s in &self.archive_index.snippets {
                items.push((false, s.id.clone()));
            }
        }
        items
    }

    pub(super) fn clamp_archive_selection(&mut self) {
        let items = self.visible_archive_items();
        if items.is_empty() {
            self.selected_archive_id = None;
            self.archive_preview = None;
        } else if self
            .selected_archive_id
            .as_ref()
            .is_none_or(|cur| !items.contains(cur))
        {
            self.selected_archive_id = Some(items[0].clone());
        }
        // Drop preview if its item was removed.
        if let Some(prev) = &self.archive_preview
            && !items
                .iter()
                .any(|(is_s, id)| *is_s == prev.is_snapshot && id == &prev.id)
        {
            self.archive_preview = None;
        }
    }

    pub(super) fn move_archive_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let items = self.visible_archive_items();
        if items.is_empty() {
            return;
        }
        let cur = self
            .selected_archive_id
            .as_ref()
            .and_then(|sel| items.iter().position(|x| x == sel))
            .unwrap_or(0);
        let next = (cur as isize + delta).clamp(0, (items.len() - 1) as isize) as usize;
        let next_sel = items[next].clone();
        self.selected_archive_id = Some(next_sel.clone());
        self.archive_scroll.scroll_to_item(next);
        if self.archive_preview.is_some() {
            cx.emit(ToolsEvent::RequestArchivePreview {
                is_snapshot: next_sel.0,
                id: next_sel.1,
            });
        }
        cx.notify();
    }

    pub(super) fn jump_archive_top(&mut self, cx: &mut Context<Self>) {
        let items = self.visible_archive_items();
        if let Some(first) = items.first().cloned() {
            self.selected_archive_id = Some(first.clone());
            self.archive_scroll.scroll_to_item(0);
            if self.archive_preview.is_some() {
                cx.emit(ToolsEvent::RequestArchivePreview {
                    is_snapshot: first.0,
                    id: first.1,
                });
            }
            cx.notify();
        }
    }

    pub(super) fn jump_archive_bottom(&mut self, cx: &mut Context<Self>) {
        let items = self.visible_archive_items();
        if let Some(last) = items.last().cloned() {
            self.selected_archive_id = Some(last.clone());
            self.archive_scroll.scroll_to_item(items.len() - 1);
            if self.archive_preview.is_some() {
                cx.emit(ToolsEvent::RequestArchivePreview {
                    is_snapshot: last.0,
                    id: last.1,
                });
            }
            cx.notify();
        }
    }

    fn selected_snapshot(&self) -> Option<&FileSnapshotEntry> {
        let (true, id) = self.selected_archive_id.as_ref()? else {
            return None;
        };
        self.archive_index.snapshots.iter().find(|s| &s.id == id)
    }

    fn selected_snippet(&self) -> Option<&SnippetArchiveEntry> {
        let (false, id) = self.selected_archive_id.as_ref()? else {
            return None;
        };
        self.archive_index.snippets.iter().find(|s| &s.id == id)
    }

    pub(super) fn handle_archive_prompt_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(prompt) = self.archive_prompt.as_mut() else {
            return false;
        };
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if key == "escape" {
            self.set_archive_prompt(None, cx);
            return true;
        }

        match prompt {
            ArchivePrompt::RestoreSnapshot {
                create_safety_snapshot,
                ..
            } => {
                match key {
                    "b" | "space" => {
                        *create_safety_snapshot = !*create_safety_snapshot;
                        cx.notify();
                    }
                    "enter" | "y" => {
                        self.commit_archive_prompt(cx);
                    }
                    "n" => {
                        self.set_archive_prompt(None, cx);
                    }
                    _ => {}
                }
                return true;
            }
            ArchivePrompt::ConfirmDelete { .. } => {
                match key {
                    "enter" | "y" => {
                        self.commit_archive_prompt(cx);
                    }
                    "n" => {
                        self.set_archive_prompt(None, cx);
                    }
                    _ => {}
                }
                return true;
            }
            _ => {}
        }

        if mods.platform {
            if key == "v"
                && let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                if let Some(input) = archive_prompt_input_mut(prompt) {
                    for ch in text.chars().filter(|c| *c != '\n' && *c != '\r') {
                        input.push(ch);
                    }
                    cx.notify();
                }
                return true;
            }
            return false;
        }

        match key {
            "enter" => self.commit_archive_prompt(cx),
            "backspace" => {
                if let Some(input) = archive_prompt_input_mut(prompt) {
                    input.pop();
                    cx.notify();
                }
            }
            _ => {
                if !mods.control
                    && let Some(kc) = event.keystroke.key_char.as_deref()
                    && !kc.chars().any(char::is_control)
                    && let Some(input) = archive_prompt_input_mut(prompt)
                {
                    input.push_str(kc);
                    cx.notify();
                }
            }
        }
        true
    }

    pub(super) fn commit_archive_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.archive_prompt.clone() else {
            return;
        };
        self.set_archive_prompt(None, cx);

        match prompt {
            ArchivePrompt::NewSnapshot { input } => {
                let label = opt_trimmed(input);
                cx.emit(ToolsEvent::CreateSnapshot { label });
            }
            ArchivePrompt::NewSnippet { input } => {
                let label = opt_trimmed(input);
                cx.emit(ToolsEvent::CreateSnippet { label });
            }
            ArchivePrompt::CloneSnapshot { id, input } => {
                let desired_name = opt_trimmed(input);
                cx.emit(ToolsEvent::CloneSnapshot { id, desired_name });
            }
            ArchivePrompt::RestoreSnapshot {
                id,
                create_safety_snapshot,
                ..
            } => {
                cx.emit(ToolsEvent::RestoreSnapshot {
                    id,
                    create_safety_snapshot,
                });
            }
            ArchivePrompt::RenameLabel {
                is_snapshot,
                id,
                input,
            } => {
                let label = opt_trimmed(input);
                cx.emit(ToolsEvent::RenameArchiveLabel {
                    is_snapshot,
                    id,
                    label,
                });
            }
            ArchivePrompt::ConfirmDelete {
                is_snapshot, id, ..
            } => {
                cx.emit(ToolsEvent::DeleteArchiveItem { is_snapshot, id });
            }
        }
    }

    pub(super) fn handle_archive_tab_key(
        &mut self,
        key: &str,
        shift: bool,
        control: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == "escape" && self.archive_preview.is_some() {
            self.set_archive_preview(None, cx);
            return true;
        }

        match (key, shift, control) {
            ("s", false, false) => {
                self.focus_handle.focus(window);
                self.set_archive_prompt(
                    Some(ArchivePrompt::NewSnapshot {
                        input: String::new(),
                    }),
                    cx,
                );
                true
            }
            ("x", false, false) => {
                self.focus_handle.focus(window);
                self.set_archive_prompt(
                    Some(ArchivePrompt::NewSnippet {
                        input: String::new(),
                    }),
                    cx,
                );
                true
            }
            ("p", false, false) => {
                if let Some((is_snapshot, id)) = self.selected_archive_id.clone() {
                    let same_preview = self
                        .archive_preview
                        .as_ref()
                        .is_some_and(|p| p.is_snapshot == is_snapshot && p.id == id);
                    if same_preview {
                        self.set_archive_preview(None, cx);
                    } else {
                        cx.emit(ToolsEvent::RequestArchivePreview { is_snapshot, id });
                    }
                }
                true
            }
            ("enter", _, _) => {
                if let Some((is_snapshot, id)) = self.selected_archive_id.clone() {
                    if is_snapshot {
                        cx.emit(ToolsEvent::RequestArchivePreview {
                            is_snapshot: true,
                            id,
                        });
                    } else {
                        cx.emit(ToolsEvent::InsertSnippet(id));
                    }
                }
                true
            }
            ("i", false, false) => {
                if let Some(snip) = self.selected_snippet() {
                    cx.emit(ToolsEvent::InsertSnippet(snip.id.clone()));
                }
                true
            }
            ("y", false, false) => {
                if let Some(snip) = self.selected_snippet() {
                    cx.emit(ToolsEvent::CopySnippet(snip.id.clone()));
                }
                true
            }
            ("c", false, false) => {
                if let Some(snap) = self.selected_snapshot().cloned() {
                    let default_name = self
                        .doc_rel_path
                        .as_deref()
                        .map(|rel| suggested_clone_name(rel, &snap))
                        .unwrap_or_else(|| "note-snapshot".to_string());
                    self.focus_handle.focus(window);
                    self.set_archive_prompt(
                        Some(ArchivePrompt::CloneSnapshot {
                            id: snap.id,
                            input: default_name,
                        }),
                        cx,
                    );
                }
                true
            }
            ("r", true, false) => {
                if let Some(snap) = self.selected_snapshot().cloned() {
                    self.focus_handle.focus(window);
                    self.set_archive_prompt(
                        Some(ArchivePrompt::RestoreSnapshot {
                            id: snap.id.clone(),
                            title: snap.display_title(),
                            create_safety_snapshot: true,
                        }),
                        cx,
                    );
                }
                true
            }
            ("r", false, false) => {
                if let Some(snap) = self.selected_snapshot().cloned() {
                    self.focus_handle.focus(window);
                    self.set_archive_prompt(
                        Some(ArchivePrompt::RenameLabel {
                            is_snapshot: true,
                            id: snap.id,
                            input: snap.label.unwrap_or_default(),
                        }),
                        cx,
                    );
                } else if let Some(snip) = self.selected_snippet().cloned() {
                    self.focus_handle.focus(window);
                    self.set_archive_prompt(
                        Some(ArchivePrompt::RenameLabel {
                            is_snapshot: false,
                            id: snip.id,
                            input: snip.label.unwrap_or_default(),
                        }),
                        cx,
                    );
                }
                true
            }
            ("d", false, false) => {
                if let Some(snap) = self.selected_snapshot().cloned() {
                    self.focus_handle.focus(window);
                    self.set_archive_prompt(
                        Some(ArchivePrompt::ConfirmDelete {
                            is_snapshot: true,
                            id: snap.id.clone(),
                            title: snap.display_title(),
                        }),
                        cx,
                    );
                } else if let Some(snip) = self.selected_snippet().cloned() {
                    self.focus_handle.focus(window);
                    self.set_archive_prompt(
                        Some(ArchivePrompt::ConfirmDelete {
                            is_snapshot: false,
                            id: snip.id.clone(),
                            title: snip.display_title(),
                        }),
                        cx,
                    );
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn render_archive_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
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
                        .child("Archives require a vault note"),
                )
                .child(
                    sharp_div()
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.muted))
                        .child(
                            "Open or create a Markdown note inside a vault (:library) to save plain .md snapshots and selection snippets under .ccwriter/archives/.",
                        ),
                )
                .into_any_element();
        }

        let snap_n = self.archive_index.snapshots.len();
        let snip_n = self.archive_index.snippets.len();

        // Top action bar: + Snapshot (s) and + Selection (x).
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
                    .id("archive-new-snapshot")
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .cursor_pointer()
                    .border_1()
                    .border_color(theme_color(theme.borders.focused))
                    .bg(theme_color(theme.surfaces.active))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(10.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme_color(theme.text.primary))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, window, cx| {
                            this.focus_handle.focus(window);
                            this.set_archive_prompt(
                                Some(ArchivePrompt::NewSnapshot {
                                    input: String::new(),
                                }),
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(sharp_div().min_w_0().truncate().child("+ Snapshot (s)")),
            )
            .child(
                sharp_div()
                    .id("archive-new-snippet")
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .cursor_pointer()
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.primary))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, window, cx| {
                            this.focus_handle.focus(window);
                            this.set_archive_prompt(
                                Some(ArchivePrompt::NewSnippet {
                                    input: String::new(),
                                }),
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(sharp_div().min_w_0().truncate().child("+ Selection (x)")),
            );

        // Sub-filter bar (`All | Files | Snippets`).
        let filters = [
            (ArchiveFilter::All, format!("All {}", snap_n + snip_n)),
            (ArchiveFilter::Snapshots, format!("Files {snap_n}")),
            (ArchiveFilter::Snippets, format!("Snippets {snip_n}")),
        ];
        let mut filter_bar = sharp_div()
            .w_full()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .flex()
            .flex_row();
        for (idx, (filt, label)) in filters.into_iter().enumerate() {
            let active = self.archive_filter == filt;
            filter_bar = filter_bar.child(
                sharp_div()
                    .id(("archive-filter", idx))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .py(px(SPACE_1 + 2.0))
                    .px(px(SPACE_1))
                    .cursor_pointer()
                    .bg(theme_color(if active {
                        theme.surfaces.active
                    } else {
                        theme.surfaces.pane
                    }))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_size(px(10.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(theme_color(if active {
                        theme.text.primary
                    } else {
                        theme.text.secondary
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, window, cx| {
                            this.focus_handle.focus(window);
                            this.archive_filter = filt;
                            this.clamp_archive_selection();
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .child(sharp_div().min_w_0().truncate().child(label)),
            );
        }

        let prompt_el = self.render_archive_prompt(theme, cx);
        let preview_el = self.render_archive_preview(theme, cx);

        let show_snaps = matches!(
            self.archive_filter,
            ArchiveFilter::All | ArchiveFilter::Snapshots
        );
        let show_snips = matches!(
            self.archive_filter,
            ArchiveFilter::All | ArchiveFilter::Snippets
        );
        let visible_snaps = if show_snaps {
            self.archive_index.snapshots.as_slice()
        } else {
            &[]
        };
        let visible_snips = if show_snips {
            self.archive_index.snippets.as_slice()
        } else {
            &[]
        };

        let list_body: AnyElement = if visible_snaps.is_empty() && visible_snips.is_empty() {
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
                        .child("No archives yet"),
                )
                .child(
                    sharp_div()
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.muted))
                        .child(
                            "Run :snapshot [label] in Normal mode for a whole-file .md snapshot, or in Visual mode to archive the selected passage.",
                        ),
                )
                .into_any_element()
        } else {
            let mut list = sharp_div()
                .id("archive-item-list")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&self.archive_scroll)
                .flex()
                .flex_col();

            if !visible_snaps.is_empty() {
                list = list.child(section_header(
                    format!("DOCUMENT SNAPSHOTS ({})", visible_snaps.len()),
                    theme,
                ));
                for (idx, snap) in visible_snaps.iter().enumerate() {
                    list = list.child(self.render_snapshot_card(snap, idx, theme, cx));
                }
            }

            if !visible_snips.is_empty() {
                list = list.child(section_header(
                    format!("SELECTION ARCHIVES ({})", visible_snips.len()),
                    theme,
                ));
                for (idx, snip) in visible_snips.iter().enumerate() {
                    list = list.child(self.render_snippet_card(snip, idx, theme, cx));
                }
            }

            list.into_any_element()
        };

        let footer = sharp_div()
            .w_full()
            .flex_shrink_0()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(theme_color(theme.borders.subtle))
            .text_size(px(10.0))
            .text_color(theme_color(theme.text.muted))
            .child("p preview  c clone  R restore  i insert  y copy  r label  d del");

        let mut container = sharp_div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(controls)
            .child(filter_bar);

        if let Some(prompt) = prompt_el {
            container = container.child(prompt);
        }
        if let Some(preview) = preview_el {
            container = container.child(preview);
        }

        container.child(list_body).child(footer).into_any_element()
    }

    fn render_archive_prompt(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.archive_prompt.as_ref()?;
        match prompt {
            ArchivePrompt::NewSnapshot { input }
            | ArchivePrompt::NewSnippet { input }
            | ArchivePrompt::CloneSnapshot { input, .. }
            | ArchivePrompt::RenameLabel { input, .. } => {
                let (title, placeholder, action_label) = match prompt {
                    ArchivePrompt::NewSnapshot { .. } => (
                        "SAVE DOCUMENT SNAPSHOT",
                        "Optional label (Enter for timestamp)…",
                        "Save (Enter)",
                    ),
                    ArchivePrompt::NewSnippet { .. } => (
                        "ARCHIVE SELECTION SNIPPET",
                        "Optional label (Enter for line range)…",
                        "Archive (Enter)",
                    ),
                    ArchivePrompt::CloneSnapshot { .. } => (
                        "CLONE SNAPSHOT TO NEW FILE",
                        "New note filename…",
                        "Clone (Enter)",
                    ),
                    ArchivePrompt::RenameLabel { .. } => (
                        "RENAME ARCHIVE LABEL",
                        "Label (empty clears label)…",
                        "Update (Enter)",
                    ),
                    _ => unreachable!(),
                };
                let display = if input.is_empty() {
                    placeholder.to_string()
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
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme_color(theme.text.accent))
                                .child(title),
                        )
                        .child(
                            sharp_div()
                                .w_full()
                                .px(px(SPACE_2))
                                .py(px(SPACE_1 + 2.0))
                                .bg(theme_color(theme.surfaces.pane))
                                .border_1()
                                .border_color(theme_color(theme.borders.focused))
                                .text_size(px(11.0))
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
                                .justify_end()
                                .gap(px(SPACE_2))
                                .child(
                                    sharp_div()
                                        .id("archive-prompt-cancel")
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
                                                this.set_archive_prompt(None, cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child("Cancel"),
                                )
                                .child(
                                    sharp_div()
                                        .id("archive-prompt-commit")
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
                                                this.commit_archive_prompt(cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child(action_label),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ArchivePrompt::RestoreSnapshot {
                title,
                create_safety_snapshot,
                ..
            } => {
                let checked = *create_safety_snapshot;
                Some(
                    sharp_div()
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .bg(theme_color(theme.surfaces.canvas))
                        .border_b_1()
                        .border_color(theme_color(theme.status.warning))
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(
                            sharp_div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme_color(theme.status.warning))
                                .child(format!("Restore “{}”?", truncate_inline(title, 34))),
                        )
                        .child(
                            sharp_div()
                                .text_size(px(10.0))
                                .text_color(theme_color(theme.text.secondary))
                                .child("Overwrites current editor buffer in one undoable step (u / Cmd+Z reverts)."),
                        )
                        .child(
                            sharp_div()
                                .id("archive-restore-safety-toggle")
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .cursor_pointer()
                                .bg(theme_color(theme.surfaces.pane))
                                .border_1()
                                .border_color(theme_color(if checked {
                                    theme.borders.focused
                                } else {
                                    theme.borders.subtle
                                }))
                                .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                .text_size(px(10.0))
                                .text_color(theme_color(theme.text.primary))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        if let Some(ArchivePrompt::RestoreSnapshot {
                                            create_safety_snapshot,
                                            ..
                                        }) = this.archive_prompt.as_mut()
                                        {
                                            *create_safety_snapshot = !*create_safety_snapshot;
                                            cx.notify();
                                        }
                                        cx.stop_propagation();
                                    }),
                                )
                                .child(if checked {
                                    "[x] Save pre-restore safety snapshot (b)"
                                } else {
                                    "[ ] Save pre-restore safety snapshot (b)"
                                }),
                        )
                        .child(
                            sharp_div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(SPACE_2))
                                .child(
                                    sharp_div()
                                        .id("archive-restore-cancel")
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
                                                this.set_archive_prompt(None, cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child("Cancel (n)"),
                                )
                                .child(
                                    sharp_div()
                                        .id("archive-restore-confirm")
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_1))
                                        .cursor_pointer()
                                        .border_1()
                                        .border_color(theme_color(theme.status.warning))
                                        .bg(theme_color(theme.surfaces.active))
                                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme_color(theme.status.warning))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _ev, _window, cx| {
                                                this.commit_archive_prompt(cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child("Restore (Enter)"),
                                ),
                        )
                        .into_any_element(),
                )
            }
            ArchivePrompt::ConfirmDelete { title, .. } => Some(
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
                            .child(format!("Delete “{}”?", truncate_inline(title, 34))),
                    )
                    .child(
                        sharp_div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(SPACE_2))
                            .child(
                                sharp_div()
                                    .id("archive-del-cancel")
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
                                            this.set_archive_prompt(None, cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Cancel (n)"),
                            )
                            .child(
                                sharp_div()
                                    .id("archive-del-confirm")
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
                                            this.commit_archive_prompt(cx);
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

    fn render_archive_preview(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let preview = self.archive_preview.as_ref()?;
        let preview_text = if preview.content.chars().count() > 4000 {
            let mut truncated: String = preview.content.chars().take(4000).collect();
            truncated.push_str("\n… (truncated in preview)");
            truncated
        } else {
            preview.content.clone()
        };

        Some(
            sharp_div()
                .w_full()
                .flex_shrink_0()
                .max_h(px(ARCHIVE_PREVIEW_MAX_HEIGHT))
                .bg(theme_color(theme.surfaces.canvas))
                .border_b_1()
                .border_color(theme_color(theme.borders.default))
                .flex()
                .flex_col()
                .child(
                    sharp_div()
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_1 + 2.0))
                        .border_b_1()
                        .border_color(theme_color(theme.borders.subtle))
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
                                .text_color(theme_color(theme.text.accent))
                                .child(format!(
                                    "PREVIEW · {} ({})",
                                    truncate_inline(&preview.title, 24),
                                    preview.meta
                                )),
                        )
                        .child(
                            sharp_div()
                                .id("archive-preview-close")
                                .px(px(SPACE_1))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(theme_color(theme.text.muted))
                                .hover(|s| s.text_color(theme_color(theme.text.primary)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.set_archive_preview(None, cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("×"),
                        ),
                )
                .child(
                    sharp_div()
                        .id("archive-preview-body")
                        .w_full()
                        .max_h(px(ARCHIVE_PREVIEW_BODY_MAX_HEIGHT))
                        .overflow_y_scroll()
                        .track_scroll(&self.archive_preview_scroll)
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .text_size(px(11.0))
                        .line_height(relative(1.35))
                        .text_color(theme_color(theme.text.primary))
                        .child(preview_text),
                )
                .into_any_element(),
        )
    }

    fn render_snapshot_card(
        &self,
        snap: &FileSnapshotEntry,
        idx: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = snap.id.clone();
        let is_selected = self
            .selected_archive_id
            .as_ref()
            .is_some_and(|(is_s, sel_id)| *is_s && sel_id == &id);

        let title = snap.display_title();
        let meta = format!(
            "{} · {}w · {}L",
            format_archive_timestamp(&snap.created_at),
            snap.word_count,
            snap.line_count
        );

        let mut inner = sharp_div()
            .flex_1()
            .min_w_0()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .line_height(relative(1.3))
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
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.primary))
                            .child(truncate_inline(&title, 34)),
                    )
                    .child(
                        sharp_div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(px(9.0))
                            .text_color(theme_color(theme.text.muted))
                            .child("FILE"),
                    ),
            )
            .child(
                sharp_div()
                    .w_full()
                    .min_w_0()
                    .overflow_x_hidden()
                    .whitespace_nowrap()
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(meta),
            );

        if !snap.excerpt.is_empty() {
            inner = inner.child(
                sharp_div()
                    .w_full()
                    .min_w_0()
                    .max_h(px(ARCHIVE_EXCERPT_MAX_HEIGHT))
                    .overflow_hidden()
                    .text_size(px(10.0))
                    .line_height(relative(1.3))
                    .text_color(theme_color(theme.text.secondary))
                    .child(truncate_inline(&snap.excerpt, 72)),
            );
        }

        if is_selected {
            let id_prev = id.clone();
            let id_clone = id.clone();
            let id_restore = id.clone();
            let id_rename = id.clone();
            let id_del = id.clone();
            let snap_for_clone = snap.clone();
            let restore_title = title.clone();
            let del_title = title.clone();
            let cur_label = snap.label.clone().unwrap_or_default();

            let actions = sharp_div()
                .w_full()
                .pt(px(SPACE_1))
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(SPACE_1))
                .child(action_chip(
                    ("snap-preview", idx),
                    "Preview (p)",
                    theme.text.primary,
                    theme.borders.default,
                    theme,
                    cx.listener(move |this, _ev, _window, cx| {
                        let same = this
                            .archive_preview
                            .as_ref()
                            .is_some_and(|p| p.is_snapshot && p.id == id_prev);
                        if same {
                            this.set_archive_preview(None, cx);
                        } else {
                            cx.emit(ToolsEvent::RequestArchivePreview {
                                is_snapshot: true,
                                id: id_prev.clone(),
                            });
                        }
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snap-clone", idx),
                    "Clone (c)",
                    theme.text.accent,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |this, _ev, window, cx| {
                        let default_name = this
                            .doc_rel_path
                            .as_deref()
                            .map(|rel| suggested_clone_name(rel, &snap_for_clone))
                            .unwrap_or_else(|| "note-snapshot".to_string());
                        this.focus_handle.focus(window);
                        this.set_archive_prompt(
                            Some(ArchivePrompt::CloneSnapshot {
                                id: id_clone.clone(),
                                input: default_name,
                            }),
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snap-restore", idx),
                    "Restore (R)",
                    theme.status.warning,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |this, _ev, window, cx| {
                        this.focus_handle.focus(window);
                        this.set_archive_prompt(
                            Some(ArchivePrompt::RestoreSnapshot {
                                id: id_restore.clone(),
                                title: restore_title.clone(),
                                create_safety_snapshot: true,
                            }),
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snap-rename", idx),
                    "Label (r)",
                    theme.text.secondary,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |this, _ev, window, cx| {
                        this.focus_handle.focus(window);
                        this.set_archive_prompt(
                            Some(ArchivePrompt::RenameLabel {
                                is_snapshot: true,
                                id: id_rename.clone(),
                                input: cur_label.clone(),
                            }),
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snap-del", idx),
                    "Del (d)",
                    theme.status.error,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |this, _ev, window, cx| {
                        this.focus_handle.focus(window);
                        this.set_archive_prompt(
                            Some(ArchivePrompt::ConfirmDelete {
                                is_snapshot: true,
                                id: id_del.clone(),
                                title: del_title.clone(),
                            }),
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ));

            inner = inner.child(actions);
        }

        let click_id = id;
        sharp_div()
            .id(("archive-snap-card", idx))
            .w_full()
            .flex_shrink_0()
            .max_h(px(if is_selected {
                ARCHIVE_CARD_SELECTED_MAX_HEIGHT
            } else {
                ARCHIVE_CARD_MAX_HEIGHT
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
                    this.selected_archive_id = Some((true, click_id.clone()));
                    if this.archive_preview.is_some() {
                        cx.emit(ToolsEvent::RequestArchivePreview {
                            is_snapshot: true,
                            id: click_id.clone(),
                        });
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(sharp_div().w(px(2.0)).bg(theme_color(if is_selected {
                theme.borders.focused
            } else {
                theme.text.accent
            })))
            .child(inner)
            .into_any_element()
    }

    fn render_snippet_card(
        &self,
        snip: &SnippetArchiveEntry,
        idx: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = snip.id.clone();
        let is_selected = self
            .selected_archive_id
            .as_ref()
            .is_some_and(|(is_s, sel_id)| !*is_s && sel_id == &id);

        let title = snip.display_title();
        let meta = format!(
            "{} · {} · {}w",
            snip.line_range_label(),
            format_archive_timestamp(&snip.created_at),
            snip.word_count
        );

        let mut inner = sharp_div()
            .flex_1()
            .min_w_0()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .line_height(relative(1.3))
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
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.primary))
                            .child(truncate_inline(&title, 34)),
                    )
                    .child(
                        sharp_div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(px(9.0))
                            .text_color(theme_color(theme.text.muted))
                            .child("SNIP"),
                    ),
            )
            .child(
                sharp_div()
                    .w_full()
                    .min_w_0()
                    .overflow_x_hidden()
                    .whitespace_nowrap()
                    .text_size(px(10.0))
                    .text_color(theme_color(theme.text.muted))
                    .child(meta),
            );

        if !snip.excerpt.is_empty() {
            inner = inner.child(
                sharp_div()
                    .w_full()
                    .min_w_0()
                    .max_h(px(ARCHIVE_EXCERPT_MAX_HEIGHT))
                    .overflow_hidden()
                    .text_size(px(10.0))
                    .line_height(relative(1.3))
                    .text_color(theme_color(theme.text.secondary))
                    .child(format!("“{}”", truncate_inline(&snip.excerpt, 72))),
            );
        }

        if is_selected {
            let id_prev = id.clone();
            let id_ins = id.clone();
            let id_copy = id.clone();
            let id_rename = id.clone();
            let id_del = id.clone();
            let del_title = title.clone();
            let cur_label = snip.label.clone().unwrap_or_default();

            let actions = sharp_div()
                .w_full()
                .pt(px(SPACE_1))
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(SPACE_1))
                .child(action_chip(
                    ("snip-insert", idx),
                    "Insert (i)",
                    theme.status.success,
                    theme.borders.default,
                    theme,
                    cx.listener(move |_this, _ev, _window, cx| {
                        cx.emit(ToolsEvent::InsertSnippet(id_ins.clone()));
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snip-preview", idx),
                    "Preview (p)",
                    theme.text.primary,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |this, _ev, _window, cx| {
                        let same = this
                            .archive_preview
                            .as_ref()
                            .is_some_and(|p| !p.is_snapshot && p.id == id_prev);
                        if same {
                            this.set_archive_preview(None, cx);
                        } else {
                            cx.emit(ToolsEvent::RequestArchivePreview {
                                is_snapshot: false,
                                id: id_prev.clone(),
                            });
                        }
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snip-copy", idx),
                    "Copy (y)",
                    theme.text.accent,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |_this, _ev, _window, cx| {
                        cx.emit(ToolsEvent::CopySnippet(id_copy.clone()));
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snip-rename", idx),
                    "Label (r)",
                    theme.text.secondary,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |this, _ev, window, cx| {
                        this.focus_handle.focus(window);
                        this.set_archive_prompt(
                            Some(ArchivePrompt::RenameLabel {
                                is_snapshot: false,
                                id: id_rename.clone(),
                                input: cur_label.clone(),
                            }),
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ))
                .child(action_chip(
                    ("snip-del", idx),
                    "Del (d)",
                    theme.status.error,
                    theme.borders.subtle,
                    theme,
                    cx.listener(move |this, _ev, window, cx| {
                        this.focus_handle.focus(window);
                        this.set_archive_prompt(
                            Some(ArchivePrompt::ConfirmDelete {
                                is_snapshot: false,
                                id: id_del.clone(),
                                title: del_title.clone(),
                            }),
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                ));

            inner = inner.child(actions);
        }

        let click_id = id;
        sharp_div()
            .id(("archive-snip-card", idx))
            .w_full()
            .flex_shrink_0()
            .max_h(px(if is_selected {
                ARCHIVE_CARD_SELECTED_MAX_HEIGHT
            } else {
                ARCHIVE_CARD_MAX_HEIGHT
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
                    this.selected_archive_id = Some((false, click_id.clone()));
                    if this.archive_preview.is_some() {
                        cx.emit(ToolsEvent::RequestArchivePreview {
                            is_snapshot: false,
                            id: click_id.clone(),
                        });
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .child(sharp_div().w(px(2.0)).bg(theme_color(if is_selected {
                theme.borders.focused
            } else {
                theme.status.success
            })))
            .child(inner)
            .into_any_element()
    }
}

fn section_header(title: String, theme: &Theme) -> AnyElement {
    sharp_div()
        .w_full()
        .flex_shrink_0()
        .px(px(SPACE_3))
        .py(px(SPACE_1 + 2.0))
        .bg(theme_color(theme.surfaces.canvas))
        .border_b_1()
        .border_color(theme_color(theme.borders.subtle))
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme_color(theme.text.muted))
        .child(title)
        .into_any_element()
}

fn action_chip(
    id: (&'static str, usize),
    label: &'static str,
    text_tok: ccw_core::theme::RgbaColor,
    border_tok: ccw_core::theme::RgbaColor,
    theme: &Theme,
    on_down: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    sharp_div()
        .id(id)
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .cursor_pointer()
        .bg(theme_color(theme.surfaces.pane))
        .border_1()
        .border_color(theme_color(border_tok))
        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_size(px(10.0))
        .text_color(theme_color(text_tok))
        .on_mouse_down(MouseButton::Left, on_down)
        .child(label)
        .into_any_element()
}

fn archive_prompt_input_mut(prompt: &mut ArchivePrompt) -> Option<&mut String> {
    match prompt {
        ArchivePrompt::NewSnapshot { input }
        | ArchivePrompt::NewSnippet { input }
        | ArchivePrompt::CloneSnapshot { input, .. }
        | ArchivePrompt::RenameLabel { input, .. } => Some(input),
        ArchivePrompt::RestoreSnapshot { .. } | ArchivePrompt::ConfirmDelete { .. } => None,
    }
}

fn opt_trimmed(raw: String) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}
