//! Right Pane — Tools: balanced top-tabbed frame (`Proof | Comments | Archive | Stats`)
//! with sharp 0px corners, pure Theme tokens, 4px visual rhythm, and full Vim navigation
//! (`h`/`l`, `Shift+1`-`4`, `j`/`k`, `gg`/`G`, `Enter`, `Tab`, `1`-`6` in Proof, `Esc`,
//! plus tab-specific actions).

use super::shift_digit_index;
use crate::ui::{
    AppConfigGlobal, AppTheme, MIN_BORDER_TEXT_INSET_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    sharp_div, theme_color,
};
use ccw_core::proof::{
    DiagnosticSeverity, IgnoreKey, ProofDiagnostic, ProofReport, ProofSuggestion,
};
use ccw_core::stats::DocumentStats;
use ccw_core::theme::{RgbaColor, Theme};
use ccw_core::vault::{ArchiveIndex, DocumentComments, RightTab};
use gpui::{
    AnyElement, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    ListAlignment, ListState, MouseButton, ScrollHandle, SharedString, Styled, Window, list,
    prelude::*, px, relative,
};
use std::ops::Range;

#[derive(Debug, Clone)]
pub enum ToolsEvent {
    ReturnFocusToEditor,
    InteractionLockChanged(bool),
    TabActivated(RightTab),
    JumpToSpan {
        byte_range: Range<usize>,
        focus_editor: bool,
    },
    ApplySuggestion {
        byte_range: Range<usize>,
        suggestion: ProofSuggestion,
    },
    IgnoreOnce(IgnoreKey),
    Unignore(IgnoreKey),
    ResetIgnored,
    AddToDictionary(String),
    ToggleProofEnabled,
    ToggleInlineUnderlines,
    SelectedDiagnosticChanged(Option<Range<usize>>),
    // Comments tab events
    RequestStartComment,
    CreateComment {
        byte_range: Range<usize>,
        body: String,
    },
    EditComment {
        id: String,
        body: String,
    },
    ToggleResolveComment(String),
    DeleteComment(String),
    SelectedCommentChanged(Option<String>),
    ShowResolvedCommentsChanged(bool),
    // Archive tab events
    CreateSnapshot {
        label: Option<String>,
    },
    CreateSnippet {
        label: Option<String>,
    },
    RequestArchivePreview {
        is_snapshot: bool,
        id: String,
    },
    CloneSnapshot {
        id: String,
        desired_name: Option<String>,
    },
    RestoreSnapshot {
        id: String,
        create_safety_snapshot: bool,
    },
    InsertSnippet(String),
    CopySnippet(String),
    RenameArchiveLabel {
        is_snapshot: bool,
        id: String,
        label: Option<String>,
    },
    DeleteArchiveItem {
        is_snapshot: bool,
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CommentPrompt {
    New {
        byte_range: Range<usize>,
        excerpt: String,
        line_1based: usize,
        input: String,
    },
    Edit {
        id: String,
        excerpt: String,
        input: String,
    },
    ConfirmDelete {
        id: String,
        excerpt: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveFilter {
    All,
    Snapshots,
    Snippets,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ArchivePrompt {
    NewSnapshot {
        input: String,
    },
    NewSnippet {
        input: String,
    },
    CloneSnapshot {
        id: String,
        input: String,
    },
    RestoreSnapshot {
        id: String,
        title: String,
        create_safety_snapshot: bool,
    },
    RenameLabel {
        is_snapshot: bool,
        id: String,
        input: String,
    },
    ConfirmDelete {
        is_snapshot: bool,
        id: String,
        title: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivePreview {
    pub is_snapshot: bool,
    pub id: String,
    pub title: String,
    pub meta: String,
    pub content: String,
}

pub struct ToolsPane {
    pub(super) focus_handle: FocusHandle,
    active_tab: RightTab,
    // Active document vault metadata
    pub(super) doc_has_vault: bool,
    pub(super) doc_rel_path: Option<String>,
    // Proof tab state
    proof_report: ProofReport,
    proof_checking: bool,
    severity_filter: Option<DiagnosticSeverity>,
    showing_ignored: bool,
    filtered_proof_indices: Vec<usize>,
    selected_proof_pos: usize,
    selected_suggestion_idx: usize,
    proof_list: ListState,
    // Comments tab state
    pub(super) comments: DocumentComments,
    pub(super) show_resolved_comments: bool,
    pub(super) unanchored_collapsed: bool,
    pub(super) selected_comment_id: Option<String>,
    pub(super) comment_prompt: Option<CommentPrompt>,
    pub(super) comments_scroll: ScrollHandle,
    // Archive tab state
    pub(super) archive_index: ArchiveIndex,
    pub(super) archive_filter: ArchiveFilter,
    pub(super) selected_archive_id: Option<(bool, String)>,
    pub(super) archive_prompt: Option<ArchivePrompt>,
    pub(super) archive_preview: Option<ArchivePreview>,
    pub(super) archive_scroll: ScrollHandle,
    pub(super) archive_preview_scroll: ScrollHandle,
    // Stats tab state
    stats: DocumentStats,
    exclude_stop_words: bool,
    selected_word_pos: usize,
    stats_scroll: ScrollHandle,
    // Vim `gg` pending state
    pub(super) pending_g: bool,
}

impl EventEmitter<ToolsEvent> for ToolsPane {}

impl ToolsPane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            active_tab: RightTab::Proof,
            doc_has_vault: false,
            doc_rel_path: None,
            proof_report: ProofReport::default(),
            proof_checking: false,
            severity_filter: None,
            showing_ignored: false,
            filtered_proof_indices: Vec::new(),
            selected_proof_pos: 0,
            selected_suggestion_idx: 0,
            proof_list: ListState::new(0, ListAlignment::Top, px(200.0)),
            comments: DocumentComments::default(),
            show_resolved_comments: false,
            unanchored_collapsed: false,
            selected_comment_id: None,
            comment_prompt: None,
            comments_scroll: ScrollHandle::new(),
            archive_index: ArchiveIndex::default(),
            archive_filter: ArchiveFilter::All,
            selected_archive_id: None,
            archive_prompt: None,
            archive_preview: None,
            archive_scroll: ScrollHandle::new(),
            archive_preview_scroll: ScrollHandle::new(),
            stats: DocumentStats::default(),
            exclude_stop_words: true,
            selected_word_pos: 0,
            stats_scroll: ScrollHandle::new(),
            pending_g: false,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// Returns `true` when an inline text input prompt (comment or archive label/name) is active.
    pub fn has_active_text_input(&self) -> bool {
        (self.active_tab == RightTab::Comments
            && matches!(
                self.comment_prompt,
                Some(CommentPrompt::New { .. } | CommentPrompt::Edit { .. })
            ))
            || (self.active_tab == RightTab::Archive
                && matches!(
                    self.archive_prompt,
                    Some(
                        ArchivePrompt::NewSnapshot { .. }
                            | ArchivePrompt::NewSnippet { .. }
                            | ArchivePrompt::CloneSnapshot { .. }
                            | ArchivePrompt::RenameLabel { .. }
                    )
                ))
    }

    pub fn clear_pending_keys(&mut self) {
        self.pending_g = false;
    }

    pub fn active_tab(&self) -> RightTab {
        self.active_tab
    }

    pub fn set_active_tab(&mut self, tab: RightTab, cx: &mut Context<Self>) {
        self.active_tab = tab;
        self.pending_g = false;
        self.emit_selected_diagnostic(cx);
        cx.emit(ToolsEvent::SelectedCommentChanged(
            if self.active_tab == RightTab::Comments {
                self.selected_comment_id.clone()
            } else {
                None
            },
        ));
        cx.emit(ToolsEvent::TabActivated(tab));
        cx.notify();
    }

    pub(super) fn update_interaction_lock(&self, cx: &mut Context<Self>) {
        let locked = self.comment_prompt.is_some()
            || self.archive_prompt.is_some()
            || self.archive_preview.is_some();
        cx.emit(ToolsEvent::InteractionLockChanged(locked));
    }

    /// Synchronize document vault context, comments, and archive index in a single atomic update.
    ///
    /// When switching to a different document (`rel_path` changes), resets per-document filter,
    /// scroll position, prompts, and preview. When `emit_events` is `false` (initial construction
    /// inside `EditorView::new`), mutates state without firing re-entrant subscriber events.
    pub fn sync_document_data(
        &mut self,
        has_vault: bool,
        rel_path: Option<String>,
        comments: Option<DocumentComments>,
        archive_index: ArchiveIndex,
        emit_events: bool,
        cx: &mut Context<Self>,
    ) {
        let doc_changed = self.doc_has_vault != has_vault || self.doc_rel_path != rel_path;
        self.doc_has_vault = has_vault;
        self.doc_rel_path = rel_path;

        if doc_changed {
            self.showing_ignored = false;
            self.comment_prompt = None;
            self.archive_prompt = None;
            self.archive_preview = None;
            self.archive_filter = ArchiveFilter::All;
            self.selected_comment_id = None;
            self.selected_archive_id = None;
            self.comments_scroll.scroll_to_item(0);
            self.archive_scroll.scroll_to_item(0);
        }

        if let Some(comments) = comments {
            self.comments = comments;
            self.clamp_comment_selection();
        }

        self.archive_index = archive_index;
        self.clamp_archive_selection();

        if emit_events {
            self.update_interaction_lock(cx);
            cx.emit(ToolsEvent::SelectedCommentChanged(
                if self.active_tab == RightTab::Comments {
                    self.selected_comment_id.clone()
                } else {
                    None
                },
            ));
        }
        cx.notify();
    }

    pub fn set_comments(
        &mut self,
        comments: DocumentComments,
        focus_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.comments = comments;
        if let Some(id) = focus_id {
            self.selected_comment_id = Some(id);
        }
        self.clamp_comment_selection();
        if let Some(id) = self.selected_comment_id.as_deref()
            && let Some(pos) = self.visible_comment_ids().iter().position(|x| x == id)
        {
            self.comments_scroll.scroll_to_item(pos);
        }
        cx.emit(ToolsEvent::SelectedCommentChanged(
            if self.active_tab == RightTab::Comments {
                self.selected_comment_id.clone()
            } else {
                None
            },
        ));
        cx.notify();
    }

    /// Highlight and scroll to a comment when the user clicks its anchored range in the editor.
    pub fn sync_selected_comment_id(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.selected_comment_id == id {
            return;
        }
        self.selected_comment_id = id.clone();
        if let Some(target_id) = id.as_deref()
            && let Some(pos) = self
                .visible_comment_ids()
                .iter()
                .position(|x| x == target_id)
        {
            self.comments_scroll.scroll_to_item(pos);
        }
        cx.notify();
    }

    pub fn set_archive_index(&mut self, index: ArchiveIndex, cx: &mut Context<Self>) {
        self.archive_index = index;
        self.clamp_archive_selection();
        self.update_interaction_lock(cx);
        cx.notify();
    }

    pub fn set_proof_checking(&mut self, checking: bool, cx: &mut Context<Self>) {
        if self.proof_checking != checking {
            self.proof_checking = checking;
            cx.notify();
        }
    }

    pub fn set_proof_report(&mut self, report: ProofReport, cx: &mut Context<Self>) {
        self.proof_report = report;
        self.proof_checking = false;
        if self.showing_ignored && self.proof_report.ignored_diagnostics.is_empty() {
            self.showing_ignored = false;
        }
        self.rebuild_filtered_proof_indices();
        self.clamp_proof_selection();
        self.emit_selected_diagnostic(cx);
        cx.notify();
    }

    pub fn set_stats(&mut self, stats: DocumentStats, cx: &mut Context<Self>) {
        self.stats = stats;
        let len = self.stats.top_words(self.exclude_stop_words).len();
        if len == 0 {
            self.selected_word_pos = 0;
        } else if self.selected_word_pos >= len {
            self.selected_word_pos = len - 1;
        }
        cx.notify();
    }

    /// Select the diagnostic corresponding to `report_index` (e.g. after `]s` / `[s` in the editor).
    pub fn sync_selected_diagnostic_index(&mut self, report_index: usize, cx: &mut Context<Self>) {
        if self.showing_ignored {
            self.showing_ignored = false;
            self.rebuild_filtered_proof_indices();
        }
        if let Some(pos) = self
            .filtered_proof_indices
            .iter()
            .position(|&idx| idx == report_index)
        {
            let prev = self.selected_proof_pos;
            self.selected_proof_pos = pos;
            self.selected_suggestion_idx = 0;
            if prev != pos {
                self.invalidate_proof_item(prev);
                self.invalidate_proof_item(pos);
            }
            self.proof_list.scroll_to_reveal_item(pos);
            cx.notify();
        } else if self.severity_filter.is_some()
            && report_index < self.proof_report.diagnostics.len()
        {
            self.severity_filter = None;
            self.rebuild_filtered_proof_indices();
            self.selected_proof_pos = report_index;
            self.selected_suggestion_idx = 0;
            self.proof_list.scroll_to_reveal_item(report_index);
            cx.notify();
        }
    }

    pub fn selected_diagnostic_range(&self) -> Option<Range<usize>> {
        if self.active_tab != RightTab::Proof {
            return None;
        }
        self.selected_diagnostic().map(|d| d.byte_range.clone())
    }

    fn invalidate_proof_item(&self, pos: usize) {
        if pos < self.proof_list.item_count() {
            self.proof_list.splice(pos..pos + 1, 1);
        }
    }

    fn current_proof_diagnostics(&self) -> &[ProofDiagnostic] {
        if self.showing_ignored {
            &self.proof_report.ignored_diagnostics
        } else {
            &self.proof_report.diagnostics
        }
    }

    fn rebuild_filtered_proof_indices(&mut self) {
        self.filtered_proof_indices = if self.showing_ignored {
            (0..self.proof_report.ignored_diagnostics.len()).collect()
        } else {
            self.proof_report.filtered_indices(self.severity_filter)
        };
        self.proof_list.reset(self.filtered_proof_indices.len());
    }

    fn set_showing_ignored(&mut self, showing: bool, cx: &mut Context<Self>) {
        let target = showing && !self.proof_report.ignored_diagnostics.is_empty();
        if self.showing_ignored == target {
            return;
        }
        self.showing_ignored = target;
        self.rebuild_filtered_proof_indices();
        self.selected_proof_pos = 0;
        self.selected_suggestion_idx = 0;
        if !self.filtered_proof_indices.is_empty() {
            self.proof_list.scroll_to_reveal_item(0);
        }
        self.emit_selected_diagnostic(cx);
        cx.notify();
    }

    fn set_severity_filter(&mut self, filter: Option<DiagnosticSeverity>, cx: &mut Context<Self>) {
        self.showing_ignored = false;
        self.severity_filter = filter;
        self.rebuild_filtered_proof_indices();
        self.selected_proof_pos = 0;
        self.selected_suggestion_idx = 0;
        if !self.filtered_proof_indices.is_empty() {
            self.proof_list.scroll_to_reveal_item(0);
        }
        self.emit_selected_diagnostic(cx);
        cx.notify();
    }

    fn cycle_severity_filter(&mut self, cx: &mut Context<Self>) {
        let next = match self.severity_filter {
            None => Some(DiagnosticSeverity::Spelling),
            Some(DiagnosticSeverity::Spelling) => Some(DiagnosticSeverity::Grammar),
            Some(DiagnosticSeverity::Grammar) => Some(DiagnosticSeverity::Style),
            Some(DiagnosticSeverity::Style) => None,
        };
        self.set_severity_filter(next, cx);
    }

    fn clamp_proof_selection(&mut self) {
        let len = self.filtered_proof_indices.len();
        if len == 0 {
            self.selected_proof_pos = 0;
            self.selected_suggestion_idx = 0;
        } else {
            if self.selected_proof_pos >= len {
                self.selected_proof_pos = len - 1;
            }
            if let Some(diag) = self.selected_diagnostic() {
                let s_len = diag.suggestions.len().min(6);
                if s_len == 0 || self.selected_suggestion_idx >= s_len {
                    self.selected_suggestion_idx = 0;
                }
            }
        }
    }

    fn selected_diagnostic(&self) -> Option<&ProofDiagnostic> {
        let report_idx = *self.filtered_proof_indices.get(self.selected_proof_pos)?;
        self.current_proof_diagnostics().get(report_idx)
    }

    fn emit_selected_diagnostic(&self, cx: &mut Context<Self>) {
        cx.emit(ToolsEvent::SelectedDiagnosticChanged(
            self.selected_diagnostic_range(),
        ));
    }

    fn select_proof_pos(&mut self, pos: usize, jump_editor: bool, cx: &mut Context<Self>) {
        let len = self.filtered_proof_indices.len();
        if len == 0 {
            self.selected_proof_pos = 0;
            self.selected_suggestion_idx = 0;
            self.emit_selected_diagnostic(cx);
            cx.notify();
            return;
        }
        let prev = self.selected_proof_pos;
        let clamped = pos.min(len - 1);
        self.selected_proof_pos = clamped;
        self.selected_suggestion_idx = 0;
        if prev != clamped {
            self.invalidate_proof_item(prev);
            self.invalidate_proof_item(clamped);
        }
        self.proof_list.scroll_to_reveal_item(clamped);
        let report_idx = self.filtered_proof_indices[clamped];
        if let Some(diag) = self.current_proof_diagnostics().get(report_idx).cloned() {
            cx.emit(ToolsEvent::SelectedDiagnosticChanged(Some(
                diag.byte_range.clone(),
            )));
            if jump_editor {
                cx.emit(ToolsEvent::JumpToSpan {
                    byte_range: diag.byte_range,
                    focus_editor: false,
                });
            }
        }
        cx.notify();
    }

    fn move_list_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        match self.active_tab {
            RightTab::Proof => {
                let len = self.filtered_proof_indices.len();
                if len == 0 {
                    return;
                }
                let next = (self.selected_proof_pos as isize + delta).clamp(0, (len - 1) as isize)
                    as usize;
                self.select_proof_pos(next, true, cx);
            }
            RightTab::Stats => {
                let len = self.stats.top_words(self.exclude_stop_words).len();
                if len == 0 {
                    return;
                }
                let next =
                    (self.selected_word_pos as isize + delta).clamp(0, (len - 1) as isize) as usize;
                self.selected_word_pos = next;
                self.stats_scroll.scroll_to_item(next);
                cx.notify();
            }
            RightTab::Comments => self.move_comment_selection(delta, cx),
            RightTab::Archive => self.move_archive_selection(delta, cx),
        }
    }

    fn jump_list_top(&mut self, cx: &mut Context<Self>) {
        match self.active_tab {
            RightTab::Proof => self.select_proof_pos(0, true, cx),
            RightTab::Stats => {
                self.selected_word_pos = 0;
                self.stats_scroll.scroll_to_item(0);
                cx.notify();
            }
            RightTab::Comments => self.jump_comments_top(cx),
            RightTab::Archive => self.jump_archive_top(cx),
        }
    }

    fn jump_list_bottom(&mut self, cx: &mut Context<Self>) {
        match self.active_tab {
            RightTab::Proof => {
                let len = self.filtered_proof_indices.len();
                if len > 0 {
                    self.select_proof_pos(len - 1, true, cx);
                }
            }
            RightTab::Stats => {
                let len = self.stats.top_words(self.exclude_stop_words).len();
                if len > 0 {
                    self.selected_word_pos = len - 1;
                    self.stats_scroll.scroll_to_item(self.selected_word_pos);
                    cx.notify();
                }
            }
            RightTab::Comments => self.jump_comments_bottom(cx),
            RightTab::Archive => self.jump_archive_bottom(cx),
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Active inline prompts capture keyboard input first (including Cmd+V paste).
        if self.active_tab == RightTab::Comments && self.handle_comment_prompt_key(event, cx) {
            cx.stop_propagation();
            return;
        }
        if self.active_tab == RightTab::Archive && self.handle_archive_prompt_key(event, cx) {
            cx.stop_propagation();
            return;
        }

        let mods = event.keystroke.modifiers;
        if mods.platform {
            return;
        }
        let key = event.keystroke.key.as_str();

        if self.pending_g {
            self.pending_g = false;
            if key == "g" && !mods.shift && !mods.control {
                self.jump_list_top(cx);
                cx.stop_propagation();
                return;
            }
        }

        // Let Archive preview dismiss cleanly on Esc before returning focus to editor.
        if key == "escape" && self.active_tab == RightTab::Archive && self.archive_preview.is_some()
        {
            self.set_archive_preview(None, cx);
            cx.stop_propagation();
            return;
        }

        // Let Proof ignored view return to active issues on Esc before leaving the pane.
        if key == "escape" && self.active_tab == RightTab::Proof && self.showing_ignored {
            self.set_showing_ignored(false, cx);
            cx.stop_propagation();
            return;
        }

        if let Some(tab_idx) = shift_digit_index(key, mods.shift, mods.control, mods.alt) {
            match tab_idx {
                0 => self.set_active_tab(RightTab::Proof, cx),
                1 => self.set_active_tab(RightTab::Comments, cx),
                2 => self.set_active_tab(RightTab::Archive, cx),
                3 => self.set_active_tab(RightTab::Stats, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }

        match (key, mods.shift, mods.control) {
            ("escape", _, _) => {
                cx.emit(ToolsEvent::ReturnFocusToEditor);
            }
            ("h", false, false) | ("left", _, _) => {
                let prev = self.active_tab.prev();
                self.set_active_tab(prev, cx);
            }
            ("l", false, false) | ("right", _, _) => {
                let next = self.active_tab.next();
                self.set_active_tab(next, cx);
            }
            (digit, false, false)
                if self.active_tab == RightTab::Proof
                    && !self.showing_ignored
                    && digit.len() == 1
                    && matches!(digit.as_bytes()[0], b'1'..=b'6') =>
            {
                let idx = (digit.as_bytes()[0] - b'1') as usize;
                if let Some(diag) = self.selected_diagnostic().cloned()
                    && let Some(suggestion) = diag.suggestions.get(idx)
                {
                    cx.emit(ToolsEvent::ApplySuggestion {
                        byte_range: diag.byte_range,
                        suggestion: suggestion.clone(),
                    });
                }
            }
            ("j", false, false) | ("down", _, _) => {
                self.move_list_selection(1, cx);
            }
            ("k", false, false) | ("up", _, _) => {
                self.move_list_selection(-1, cx);
            }
            ("g", false, false) => {
                self.pending_g = true;
            }
            ("g", true, false) => {
                self.jump_list_bottom(cx);
            }
            ("tab", false, false) if self.active_tab == RightTab::Proof => {
                if !self.showing_ignored
                    && let Some(diag) = self.selected_diagnostic()
                {
                    let count = diag.suggestions.len().min(6);
                    if count > 1 {
                        self.selected_suggestion_idx = (self.selected_suggestion_idx + 1) % count;
                        cx.notify();
                    }
                }
            }
            ("tab", true, false) if self.active_tab == RightTab::Proof => {
                if !self.showing_ignored
                    && let Some(diag) = self.selected_diagnostic()
                {
                    let count = diag.suggestions.len().min(6);
                    if count > 1 {
                        self.selected_suggestion_idx =
                            (self.selected_suggestion_idx + count - 1) % count;
                        cx.notify();
                    }
                }
            }
            ("enter", _, _) if self.active_tab == RightTab::Proof => {
                if let Some(diag) = self.selected_diagnostic().cloned() {
                    if self.showing_ignored {
                        cx.emit(ToolsEvent::Unignore(diag.ignore_key()));
                    } else if let Some(suggestion) =
                        diag.suggestions.get(self.selected_suggestion_idx)
                    {
                        cx.emit(ToolsEvent::ApplySuggestion {
                            byte_range: diag.byte_range,
                            suggestion: suggestion.clone(),
                        });
                    } else {
                        cx.emit(ToolsEvent::JumpToSpan {
                            byte_range: diag.byte_range,
                            focus_editor: true,
                        });
                    }
                }
            }
            ("o", false, false) if self.active_tab == RightTab::Proof => {
                if let Some(diag) = self.selected_diagnostic().cloned() {
                    cx.emit(ToolsEvent::JumpToSpan {
                        byte_range: diag.byte_range,
                        focus_editor: true,
                    });
                }
            }
            ("i", false, false) if self.active_tab == RightTab::Proof => {
                if let Some(diag) = self.selected_diagnostic() {
                    if self.showing_ignored {
                        cx.emit(ToolsEvent::Unignore(diag.ignore_key()));
                    } else {
                        cx.emit(ToolsEvent::IgnoreOnce(diag.ignore_key()));
                    }
                }
            }
            ("r", false, false) if self.active_tab == RightTab::Proof && self.showing_ignored => {
                if let Some(diag) = self.selected_diagnostic() {
                    cx.emit(ToolsEvent::Unignore(diag.ignore_key()));
                }
            }
            ("i", true, false) if self.active_tab == RightTab::Proof => {
                self.set_showing_ignored(!self.showing_ignored, cx);
            }
            ("a", false, false) if self.active_tab == RightTab::Proof => {
                if !self.showing_ignored
                    && let Some(diag) = self.selected_diagnostic()
                    && diag.can_add_to_dictionary
                {
                    cx.emit(ToolsEvent::AddToDictionary(diag.offending_text.clone()));
                }
            }
            ("f", false, false) if self.active_tab == RightTab::Proof => {
                self.cycle_severity_filter(cx);
            }
            ("p", false, false) if self.active_tab == RightTab::Proof => {
                cx.emit(ToolsEvent::ToggleProofEnabled);
            }
            ("u", false, false) if self.active_tab == RightTab::Proof => {
                cx.emit(ToolsEvent::ToggleInlineUnderlines);
            }
            ("s", false, false) if self.active_tab == RightTab::Stats => {
                self.exclude_stop_words = !self.exclude_stop_words;
                self.selected_word_pos = 0;
                self.stats_scroll.scroll_to_item(0);
                cx.notify();
            }
            _ => {
                let handled = match self.active_tab {
                    RightTab::Comments => {
                        self.handle_comments_tab_key(key, mods.shift, mods.control, window, cx)
                    }
                    RightTab::Archive => {
                        self.handle_archive_tab_key(key, mods.shift, mods.control, window, cx)
                    }
                    _ => false,
                };
                if !handled {
                    return;
                }
            }
        }
        cx.stop_propagation();
    }

    fn render_proof_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (proof_enabled, inline_underlines) = {
            let cfg = &cx.global::<AppConfigGlobal>().0.proofing;
            (cfg.enabled, cfg.inline_underlines)
        };
        let (spell_n, gram_n, style_n) = self.proof_report.counts();
        let total_n = self.proof_report.len();

        let status_label = if !proof_enabled {
            "Proofing off".to_string()
        } else if self.proof_checking {
            "Checking…".to_string()
        } else if total_n == 0 {
            "No issues".to_string()
        } else if total_n == 1 {
            "1 issue".to_string()
        } else {
            format!("{total_n} issues")
        };

        // Top controls bar: status + master Proof toggle + Inline underline toggle.
        let controls = sharp_div()
            .w_full()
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
                    .text_color(theme_color(if !proof_enabled {
                        theme.text.muted
                    } else if total_n == 0 {
                        theme.status.success
                    } else {
                        theme.text.primary
                    }))
                    .child(status_label),
            )
            .child(
                sharp_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        sharp_div()
                            .id("proof-underline-toggle")
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .cursor_pointer()
                            .border_1()
                            .border_color(theme_color(if inline_underlines && proof_enabled {
                                theme.borders.default
                            } else {
                                theme.borders.subtle
                            }))
                            .bg(theme_color(if inline_underlines && proof_enabled {
                                theme.surfaces.active
                            } else {
                                theme.surfaces.pane
                            }))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .text_size(px(10.0))
                            .text_color(theme_color(if inline_underlines && proof_enabled {
                                theme.text.primary
                            } else {
                                theme.text.muted
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_this, _ev, _window, cx| {
                                    cx.emit(ToolsEvent::ToggleInlineUnderlines);
                                    cx.stop_propagation();
                                }),
                            )
                            .child("Line"),
                    )
                    .child(
                        sharp_div()
                            .id("proof-master-toggle")
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .cursor_pointer()
                            .border_1()
                            .border_color(theme_color(if proof_enabled {
                                theme.borders.focused
                            } else {
                                theme.borders.subtle
                            }))
                            .bg(theme_color(if proof_enabled {
                                theme.surfaces.active
                            } else {
                                theme.surfaces.pane
                            }))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(if proof_enabled {
                                theme.text.primary
                            } else {
                                theme.text.muted
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|_this, _ev, _window, cx| {
                                    cx.emit(ToolsEvent::ToggleProofEnabled);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(if proof_enabled { "On" } else { "Off" }),
                    ),
            );

        // Severity filter bar (`All | Spell | Gram | Style`).
        let filter_options: [(Option<DiagnosticSeverity>, &str, usize, RgbaColor); 4] = [
            (None, "All", total_n, theme.text.primary),
            (
                Some(DiagnosticSeverity::Spelling),
                DiagnosticSeverity::Spelling.short_label(),
                spell_n,
                theme.proof.spelling,
            ),
            (
                Some(DiagnosticSeverity::Grammar),
                DiagnosticSeverity::Grammar.short_label(),
                gram_n,
                theme.proof.grammar,
            ),
            (
                Some(DiagnosticSeverity::Style),
                DiagnosticSeverity::Style.short_label(),
                style_n,
                theme.proof.style,
            ),
        ];

        let mut filter_bar = sharp_div()
            .w_full()
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .flex()
            .flex_row();

        for (idx, (filter_val, label, count, dot_color)) in filter_options.into_iter().enumerate() {
            let active = !self.showing_ignored && self.severity_filter == filter_val;
            filter_bar = filter_bar.child(
                sharp_div()
                    .id(("proof-filter", idx))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .py(px(SPACE_2))
                    .px(px(SPACE_1))
                    .cursor_pointer()
                    .bg(theme_color(if active {
                        theme.surfaces.active
                    } else {
                        theme.surfaces.pane
                    }))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .flex()
                    .flex_row()
                    .justify_center()
                    .items_center()
                    .gap(px(SPACE_1))
                    .text_size(px(10.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(theme_color(if active {
                        dot_color
                    } else {
                        theme.text.secondary
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, window, cx| {
                            this.focus_handle.focus(window);
                            this.set_severity_filter(filter_val, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(format!("{label} {count}")),
            );
        }

        // Virtualized diagnostic list (O(viewport) even for 50k-word manuscripts with 1,000+ issues).
        let filtered_len = self.filtered_proof_indices.len();
        let list_body: AnyElement = if !proof_enabled {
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
                        .child("Harper proofing is paused"),
                )
                .child(
                    sharp_div()
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.muted))
                        .child("Press p or click Off above to re-enable local spelling, grammar, and style checks."),
                )
                .into_any_element()
        } else if filtered_len == 0 {
            let empty_title = if self.proof_checking {
                "Analyzing document…"
            } else if total_n == 0 {
                "Everything looks clean"
            } else {
                "No issues in this category"
            };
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
                        .text_color(theme_color(if total_n == 0 && !self.proof_checking {
                            theme.status.success
                        } else {
                            theme.text.secondary
                        }))
                        .child(empty_title),
                )
                .child(
                    sharp_div()
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.text.muted))
                        .child(
                            "Use ]s / [s to jump issues, z= for quick fixes, and zg to add words.",
                        ),
                )
                .into_any_element()
        } else {
            let pane = cx.entity().clone();
            sharp_div()
                .flex_1()
                .w_full()
                .min_h_0()
                .overflow_hidden()
                .child(
                    list(self.proof_list.clone(), move |pos, _window, cx| {
                        let theme = cx.global::<AppTheme>().0.clone();
                        let (
                            diag,
                            is_selected,
                            selected_suggestion_idx,
                            total_filtered,
                            showing_ignored,
                        ) = {
                            let this = pane.read(cx);
                            let Some(&report_idx) = this.filtered_proof_indices.get(pos) else {
                                return sharp_div().into_any_element();
                            };
                            let Some(diag) = this.current_proof_diagnostics().get(report_idx)
                            else {
                                return sharp_div().into_any_element();
                            };
                            (
                                diag.clone(),
                                pos == this.selected_proof_pos,
                                this.selected_suggestion_idx,
                                this.filtered_proof_indices.len(),
                                this.showing_ignored,
                            )
                        };

                        let sev_color = match diag.severity {
                            DiagnosticSeverity::Spelling => theme.proof.spelling,
                            DiagnosticSeverity::Grammar => theme.proof.grammar,
                            DiagnosticSeverity::Style => theme.proof.style,
                        };

                        let pane_select = pane.clone();
                        let mut card_content = sharp_div()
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
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .child(
                                                sharp_div()
                                                    .flex_shrink_0()
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme_color(sev_color))
                                                    .child(diag.severity.label()),
                                            )
                                            .child(
                                                sharp_div()
                                                    .min_w_0()
                                                    .overflow_x_hidden()
                                                    .whitespace_nowrap()
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme_color(theme.text.primary))
                                                    .child(format!(
                                                        "“{}”",
                                                        truncate_inline(&diag.offending_text, 20)
                                                    )),
                                            ),
                                    )
                                    .child(
                                        sharp_div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_size(px(10.0))
                                            .text_color(theme_color(theme.text.muted))
                                            .child(if is_selected {
                                                format!(
                                                    "L{} · {}/{}",
                                                    diag.line + 1,
                                                    pos + 1,
                                                    total_filtered
                                                )
                                            } else {
                                                format!("L{}", diag.line + 1)
                                            }),
                                    ),
                            );

                        if !is_selected {
                            card_content = card_content.child(
                                sharp_div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_x_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(11.0))
                                    .text_color(theme_color(theme.text.secondary))
                                    .child(truncate_inline(&diag.message, 46)),
                            );
                        }

                        let header_row = sharp_div()
                            .id(("proof-card", pos))
                            .w_full()
                            .bg(theme_color(if is_selected {
                                theme.surfaces.active
                            } else {
                                theme.surfaces.pane
                            }))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .on_mouse_down(MouseButton::Left, move |_ev, window, cx| {
                                pane_select.update(cx, |this, cx| {
                                    this.focus_handle.focus(window);
                                    this.select_proof_pos(pos, true, cx);
                                });
                                cx.stop_propagation();
                            })
                            .child(sharp_div().w(px(2.0)).bg(theme_color(sev_color)))
                            .child(card_content);

                        let mut item = sharp_div()
                            .w_full()
                            .border_b_1()
                            .border_color(theme_color(theme.borders.subtle))
                            .flex()
                            .flex_col()
                            .child(header_row);

                        // Inline accept / decline controls directly below the currently selected issue.
                        if is_selected {
                            let mut inline_body = sharp_div()
                                .flex_1()
                                .min_w_0()
                                .px(px(SPACE_3))
                                .py(px(SPACE_2))
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_2))
                                .line_height(relative(1.3))
                                .child(
                                    sharp_div()
                                        .w_full()
                                        .min_w_0()
                                        .text_size(px(11.0))
                                        .text_color(theme_color(theme.text.primary))
                                        .child(diag.message.clone()),
                                );

                            if !showing_ignored && !diag.suggestions.is_empty() {
                                let mut suggestions_row = sharp_div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(SPACE_1));

                                for (s_idx, sug) in diag.suggestions.iter().take(6).enumerate() {
                                    let s_selected = s_idx == selected_suggestion_idx;
                                    let byte_range = diag.byte_range.clone();
                                    let suggestion = sug.clone();
                                    let pane_apply = pane.clone();
                                    suggestions_row = suggestions_row.child(
                                        sharp_div()
                                            .id(("proof-sug", pos * 16 + s_idx))
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_1))
                                            .cursor_pointer()
                                            .border_1()
                                            .border_color(theme_color(if s_selected {
                                                theme.borders.focused
                                            } else {
                                                theme.borders.default
                                            }))
                                            .bg(theme_color(theme.surfaces.canvas))
                                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .text_size(px(11.0))
                                            .font_weight(if s_selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(theme_color(theme.text.primary))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                move |_ev, _window, cx| {
                                                    pane_apply.update(cx, |_this, cx| {
                                                        cx.emit(ToolsEvent::ApplySuggestion {
                                                            byte_range: byte_range.clone(),
                                                            suggestion: suggestion.clone(),
                                                        });
                                                    });
                                                    cx.stop_propagation();
                                                },
                                            )
                                            .child(
                                                sharp_div()
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme_color(if s_selected {
                                                        theme.text.accent
                                                    } else {
                                                        theme.text.muted
                                                    }))
                                                    .child(format!("{}", s_idx + 1)),
                                            )
                                            .child(sug.display_label()),
                                    );
                                }
                                inline_body = inline_body.child(suggestions_row);
                            }

                            let ignore_key = diag.ignore_key();
                            let pane_ignore = pane.clone();
                            let mut actions_row = sharp_div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(
                                    sharp_div()
                                        .id(("proof-ignore-selected", pos))
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_1))
                                        .cursor_pointer()
                                        .bg(theme_color(theme.surfaces.pane))
                                        .border_1()
                                        .border_color(theme_color(theme.borders.subtle))
                                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                        .text_size(px(10.0))
                                        .text_color(theme_color(if showing_ignored {
                                            theme.text.accent
                                        } else {
                                            theme.text.secondary
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev, _window, cx| {
                                                pane_ignore.update(cx, |_this, cx| {
                                                    if showing_ignored {
                                                        cx.emit(ToolsEvent::Unignore(
                                                            ignore_key.clone(),
                                                        ));
                                                    } else {
                                                        cx.emit(ToolsEvent::IgnoreOnce(
                                                            ignore_key.clone(),
                                                        ));
                                                    }
                                                });
                                                cx.stop_propagation();
                                            },
                                        )
                                        .child(if showing_ignored {
                                            "Restore (r)"
                                        } else {
                                            "Ignore once (i)"
                                        }),
                                );

                            if !showing_ignored && diag.can_add_to_dictionary {
                                let word_for_dict = diag.offending_text.clone();
                                let pane_dict = pane.clone();
                                actions_row = actions_row.child(
                                    sharp_div()
                                        .id(("proof-add-dict-selected", pos))
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_1))
                                        .cursor_pointer()
                                        .bg(theme_color(theme.surfaces.pane))
                                        .border_1()
                                        .border_color(theme_color(theme.borders.subtle))
                                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                        .text_size(px(10.0))
                                        .text_color(theme_color(theme.text.accent))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev, _window, cx| {
                                                pane_dict.update(cx, |_this, cx| {
                                                    cx.emit(ToolsEvent::AddToDictionary(
                                                        word_for_dict.clone(),
                                                    ));
                                                });
                                                cx.stop_propagation();
                                            },
                                        )
                                        .child("+ Dictionary (a)"),
                                );
                            }

                            item = item.child(
                                sharp_div()
                                    .w_full()
                                    .border_t_1()
                                    .border_color(theme_color(theme.borders.subtle))
                                    .bg(theme_color(theme.surfaces.overlay))
                                    .flex()
                                    .flex_row()
                                    .child(sharp_div().w(px(2.0)).bg(theme_color(sev_color)))
                                    .child(inline_body.child(actions_row)),
                            );
                        }

                        item.into_any_element()
                    })
                    .size_full(),
                )
                .into_any_element()
        };

        let ignored_n = self.proof_report.ignored_diagnostics.len();
        let showing_ignored = self.showing_ignored;
        let ignored_bar = (proof_enabled && (ignored_n > 0 || showing_ignored)).then(|| {
            sharp_div()
                .w_full()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .border_t_1()
                .border_color(theme_color(theme.borders.subtle))
                .bg(theme_color(if showing_ignored {
                    theme.surfaces.active
                } else {
                    theme.surfaces.pane
                }))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    sharp_div()
                        .id("proof-ignored-toggle")
                        .cursor_pointer()
                        .text_size(px(10.0))
                        .font_weight(if showing_ignored {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(theme_color(if showing_ignored {
                            theme.text.primary
                        } else {
                            theme.text.muted
                        }))
                        .hover(|s| s.text_color(theme_color(theme.text.primary)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, window, cx| {
                                this.focus_handle.focus(window);
                                this.set_showing_ignored(!this.showing_ignored, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child(if showing_ignored {
                            format!("← Active ({total_n})")
                        } else {
                            format!("Ignored ({ignored_n})")
                        }),
                )
                .child(
                    sharp_div()
                        .id("proof-ignored-reset")
                        .px(px(SPACE_1))
                        .cursor_pointer()
                        .text_size(px(10.0))
                        .text_color(theme_color(theme.text.muted))
                        .hover(|s| s.text_color(theme_color(theme.text.secondary)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _ev, window, cx| {
                                this.focus_handle.focus(window);
                                cx.emit(ToolsEvent::ResetIgnored);
                                cx.stop_propagation();
                            }),
                        )
                        .child(if showing_ignored {
                            "Reset all"
                        } else {
                            "Reset"
                        }),
                )
        });

        let footer = sharp_div()
            .w_full()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(theme_color(theme.borders.subtle))
            .text_size(px(10.0))
            .text_color(theme_color(theme.text.muted))
            .child(if showing_ignored {
                "j/k nav · r restore · Esc back"
            } else {
                "j/k nav · 1-6/Enter fix · f filter · p on/off"
            });

        let mut container = sharp_div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(controls)
            .child(filter_bar)
            .child(list_body);
        if let Some(bar) = ignored_bar {
            container = container.child(bar);
        }
        container.child(footer).into_any_element()
    }

    fn render_stats_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let stats = &self.stats;
        let top_words = stats.top_words(self.exclude_stop_words);
        let max_count = top_words.first().map(|w| w.count).unwrap_or(1).max(1);

        let metric_card = |label: &'static str, value: String, sub: Option<String>| {
            let mut card = sharp_div()
                .flex_1()
                .p(px(SPACE_2))
                .bg(theme_color(theme.surfaces.canvas))
                .border_1()
                .border_color(theme_color(theme.borders.subtle))
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    sharp_div()
                        .text_size(px(10.0))
                        .text_color(theme_color(theme.text.muted))
                        .child(label),
                )
                .child(
                    sharp_div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme_color(theme.text.primary))
                        .child(value),
                );
            if let Some(sub_text) = sub {
                card = card.child(
                    sharp_div()
                        .text_size(px(10.0))
                        .text_color(theme_color(theme.text.secondary))
                        .child(sub_text),
                );
            }
            card
        };

        let reading_sub = Some(format!("@ {} wpm", stats.reading_wpm));
        let avg_sent = if stats.sentences > 0 {
            format!("{:.1} words", stats.avg_sentence_length)
        } else {
            "—".to_string()
        };
        let avg_syl = if stats.words > 0 {
            format!("{:.2} / word", stats.syllables as f64 / stats.words as f64)
        } else {
            "—".to_string()
        };

        let metrics_grid = sharp_div()
            .w_full()
            .p(px(SPACE_3))
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                sharp_div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(SPACE_2))
                    .child(metric_card("WORDS", format_usize(stats.words), None))
                    .child(metric_card(
                        "READING TIME",
                        stats.reading_time_display(),
                        reading_sub,
                    )),
            )
            .child(
                sharp_div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(SPACE_2))
                    .child(metric_card(
                        "CHARACTERS",
                        format_usize(stats.chars_with_spaces),
                        None,
                    ))
                    .child(metric_card(
                        "NO SPACES",
                        format_usize(stats.chars_without_spaces),
                        None,
                    )),
            )
            .child(
                sharp_div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(SPACE_2))
                    .child(metric_card(
                        "SENTENCES",
                        format_usize(stats.sentences),
                        None,
                    ))
                    .child(metric_card(
                        "PARAGRAPHS",
                        format_usize(stats.paragraphs),
                        None,
                    )),
            )
            .child(
                sharp_div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(SPACE_2))
                    .child(metric_card("AVG SENTENCE", avg_sent, None))
                    .child(metric_card("SYLLABLES", avg_syl, None)),
            );

        // Readability section (Flesch Reading Ease & Flesch-Kincaid Grade Level).
        let ease_val = stats
            .flesch_reading_ease
            .map(|v| format!("{v:.1}"))
            .unwrap_or_else(|| "—".to_string());
        let grade_val = stats
            .flesch_kincaid_grade
            .map(|v| format!("Grade {v:.1}"))
            .unwrap_or_else(|| "—".to_string());

        let readability = sharp_div()
            .w_full()
            .px(px(SPACE_3))
            .py(px(SPACE_3))
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                sharp_div()
                    .text_size(px(10.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme_color(theme.text.muted))
                    .child("READABILITY"),
            )
            .child(
                sharp_div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .gap(px(SPACE_2))
                    .child(metric_card(
                        "FLESCH EASE",
                        ease_val,
                        Some(stats.readability_band().to_string()),
                    ))
                    .child(metric_card("FLESCH-KINCAID", grade_val, None)),
            );

        // Word frequency header with stop-word toggle.
        let freq_header = sharp_div()
            .w_full()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                sharp_div()
                    .text_size(px(10.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme_color(theme.text.muted))
                    .child("TOP WORDS"),
            )
            .child(
                sharp_div()
                    .id("stats-stop-word-toggle")
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .cursor_pointer()
                    .border_1()
                    .border_color(theme_color(if self.exclude_stop_words {
                        theme.borders.focused
                    } else {
                        theme.borders.subtle
                    }))
                    .bg(theme_color(if self.exclude_stop_words {
                        theme.surfaces.active
                    } else {
                        theme.surfaces.pane
                    }))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .text_size(px(10.0))
                    .text_color(theme_color(if self.exclude_stop_words {
                        theme.text.primary
                    } else {
                        theme.text.secondary
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, window, cx| {
                            this.focus_handle.focus(window);
                            this.exclude_stop_words = !this.exclude_stop_words;
                            this.selected_word_pos = 0;
                            this.stats_scroll.scroll_to_item(0);
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .child(if self.exclude_stop_words {
                        "Stop words: Off"
                    } else {
                        "Stop words: On"
                    }),
            );

        let freq_list: AnyElement = if top_words.is_empty() {
            sharp_div()
                .flex_1()
                .w_full()
                .p(px(SPACE_4))
                .text_size(px(11.0))
                .text_color(theme_color(theme.text.muted))
                .child("Start writing to see word frequency.")
                .into_any_element()
        } else {
            let mut list = sharp_div()
                .id("stats-word-freq-list")
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&self.stats_scroll)
                .flex()
                .flex_col();

            for (idx, entry) in top_words.iter().enumerate() {
                let is_selected = idx == self.selected_word_pos;
                let ratio = (entry.count as f32 / max_count as f32).clamp(0.05, 1.0);
                list = list.child(
                    sharp_div()
                        .id(("stats-word-row", idx))
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .bg(theme_color(if is_selected {
                            theme.surfaces.active
                        } else {
                            theme.surfaces.pane
                        }))
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, window, cx| {
                                this.focus_handle.focus(window);
                                this.selected_word_pos = idx;
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        )
                        .child(
                            sharp_div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_2))
                                .child(
                                    sharp_div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .child(
                                            sharp_div()
                                                .w(px(20.0))
                                                .text_size(px(10.0))
                                                .text_color(theme_color(theme.text.muted))
                                                .child(format!("{}.", idx + 1)),
                                        )
                                        .child(
                                            sharp_div()
                                                .text_size(px(12.0))
                                                .text_color(theme_color(theme.text.primary))
                                                .child(entry.word.clone()),
                                        ),
                                )
                                .child(
                                    sharp_div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme_color(theme.text.secondary))
                                        .child(format_usize(entry.count)),
                                ),
                        )
                        .child(
                            sharp_div()
                                .w_full()
                                .h(px(2.0))
                                .bg(theme_color(theme.surfaces.canvas))
                                .child(
                                    sharp_div()
                                        .h(px(2.0))
                                        .w(gpui::relative(ratio))
                                        .bg(theme_color(theme.borders.focused)),
                                ),
                        ),
                );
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
            .child("j/k scroll  s toggle stop words  h/l tabs");

        sharp_div()
            .flex_1()
            .w_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(metrics_grid)
            .child(readability)
            .child(freq_header)
            .child(freq_list)
            .child(footer)
            .into_any_element()
    }
}

impl Focusable for ToolsPane {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ToolsPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<AppTheme>().0.clone();
        let (mono, proof_enabled): (SharedString, bool) = {
            let cfg = &cx.global::<AppConfigGlobal>().0;
            (
                cfg.appearance.mono_font_family.clone().into(),
                cfg.proofing.enabled,
            )
        };
        let proof_badge = if proof_enabled && !self.proof_report.is_empty() {
            Some(self.proof_report.len())
        } else {
            None
        };
        let comments_badge = {
            let open = self.comments.open_count();
            (open > 0).then_some(open)
        };
        let archive_badge = {
            let total = self.archive_index.total_count();
            (total > 0).then_some(total)
        };

        // Four equal-rhythm top tabs (`Proof | Comments | Archive | Stats`).
        let mut tab_bar = sharp_div()
            .w_full()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .bg(theme_color(theme.surfaces.pane))
            .flex()
            .flex_row();

        for (i, tab) in RightTab::ALL.iter().copied().enumerate() {
            let is_active = tab == self.active_tab;
            let label = match tab {
                RightTab::Proof => match proof_badge {
                    Some(n) => format!("{} ({n})", tab.label()),
                    None => tab.label().to_string(),
                },
                RightTab::Comments => match comments_badge {
                    Some(n) => format!("{} ({n})", tab.label()),
                    None => tab.label().to_string(),
                },
                RightTab::Archive => match archive_badge {
                    Some(n) => format!("{} ({n})", tab.label()),
                    None => tab.label().to_string(),
                },
                RightTab::Stats => tab.label().to_string(),
            };
            tab_bar = tab_bar.child(
                sharp_div()
                    .id(("tools-tab", i))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .py(px(SPACE_3))
                    .px(px(SPACE_1 + MIN_BORDER_TEXT_INSET_PX))
                    .flex()
                    .justify_center()
                    .items_center()
                    .cursor_pointer()
                    .border_b_2()
                    .border_color(if is_active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .bg(if is_active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .text_size(px(11.0))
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, window, cx| {
                            this.focus_handle.focus(window);
                            this.set_active_tab(tab, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(sharp_div().min_w_0().truncate().child(label)),
            );
        }

        let body = match self.active_tab {
            RightTab::Proof => self.render_proof_tab(&theme, cx),
            RightTab::Comments => self.render_comments_tab(&theme, cx),
            RightTab::Archive => self.render_archive_tab(&theme, cx),
            RightTab::Stats => self.render_stats_tab(&theme, cx),
        };

        sharp_div()
            .size_full()
            .bg(theme_color(theme.surfaces.pane))
            .text_color(theme_color(theme.text.primary))
            .font_family(mono)
            .key_context("ToolsPane")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_col()
            .child(tab_bar)
            .child(body)
    }
}

pub(super) fn truncate_inline(s: &str, max_chars: usize) -> String {
    let single_line: String = s
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let count = single_line.chars().count();
    if count <= max_chars {
        single_line
    } else {
        let mut out: String = single_line
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect();
        out.push('…');
        out
    }
}

fn format_usize(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}
