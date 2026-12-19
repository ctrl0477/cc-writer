//! Distraction-free GPUI editor view backed by `ccw_core::buffer::TextBuffer`
//! and `ccw_core::vim::VimEngine`.

pub mod canvas;
pub mod images;
pub mod layout;

use crate::editor::canvas::EditorCanvasElement;
use crate::editor::layout::{CanvasClickAction, LayoutContext, ParagraphLayoutCache};
use crate::overlays::proof_hover::{
    HOVER_HIDE_DELAY_MS, HOVER_SHOW_DELAY_MS, HoverPopoverRenderContext, HoverProofAction,
    HoverProofPopoverState, render_proof_hover_popover,
};
use crate::overlays::proof_quick_fix::{ProofQuickFixEvent, ProofQuickFixModal};
use crate::overlays::quick_switcher::{QuickSwitcherEvent, QuickSwitcherModal};
use crate::overlays::{TransientNotice, render_transient_overlay};
use crate::panes::library::{LibraryEvent, LibraryPane};
use crate::panes::tools::{ArchivePreview, ToolsEvent, ToolsPane};
use crate::panes::{EDGE_HOT_ZONE_PX, PANE_HIDE_DEBOUNCE_MS, RESIZE_HANDLE_PX};
use crate::settings::{SettingsEvent, SettingsModal, SettingsTab};
use crate::ui::{
    AppConfigGlobal, AppPathsGlobal, AppStateGlobal, AppTheme, SPACE_1, SPACE_2, SPACE_3, SPACE_4,
    sharp_div, theme_color,
};
use crate::vault_store::{AppVaultStore, VaultStoreEvent};
use crate::{
    Copy, Cut, ExportDocx, FormatBlockquote, FormatBold, FormatBulletList, FormatHeading1,
    FormatHeading2, FormatHeading3, FormatHeading4, FormatHeading5, FormatHeading6,
    FormatHeadingClear, FormatHighlight, FormatInlineCode, FormatInlineMath, FormatItalic,
    FormatLink, FormatStrikethrough, FormatTable, FormatTaskList, InsertCallout, InsertCodeBlock,
    InsertFootnote, InsertHorizontalRule, InsertMathBlock, InsertTable, OpenSettings, Paste,
    QuickSwitcher, Redo, Save, SelectAll, Undo,
};
use ccw_core::buffer::{ExternalDiskChange, Selection, TextBuffer};
use ccw_core::config::FocusDimmingMode;
use ccw_core::export::{
    DocxExportOptions, export_markdown_to_docx, resolve_export_path, suggested_export_filename,
};
use ccw_core::markdown::{
    ActiveReveal, MarkdownCache, MarkdownDocument, active_focus_range, is_safe_open_url,
};
use ccw_core::markdown_fmt::{
    MarkdownBlockTemplate, format_table_at_cursor, insert_markdown_block, insert_or_wrap_link,
    set_heading_level, toggle_inline_format, toggle_line_prefix,
};
use ccw_core::proof::{
    IgnoreKey, ProofDiagnostic, ProofReport, ProofRequest, ProofSuggestion, adjust_cursor_for_edit,
    analyze_document, append_dictionary_word, load_dictionary_words,
};
use ccw_core::stats::{DocumentStats, compute_stats};
use ccw_core::theme::Theme;
use ccw_core::vault::{
    ArchiveIndex, DocumentComments, PaneController, PaneEffect, PaneEvent, PaneSide, RightTab,
    Vault, VaultTree, clone_snapshot_to_new_file, default_line_anchor_range, delete_snapshot,
    delete_snippet, find_vault_containing_path, is_image_file_name, is_markdown_file_name,
    load_archive_index, load_comments_sidecar, load_proof_ignores, read_snapshot_content,
    read_snippet_content, rename_snapshot_label, rename_snippet_label,
    resolve_relative_vault_target, restore_snapshot_to_buffer, save_comments_sidecar,
    save_file_snapshot, save_proof_ignores, save_selection_snippet, strip_md_extension,
};
use ccw_core::vim::{
    ExCommand, KeyCode, KeyInput, Modifiers, MotionLayout, ScrollCommand, StatusMessage, VimConfig,
    VimEffect, VimEngine, VimMode, VisualKind,
};
use gpui::{
    Bounds, ClipboardItem, Context, Entity, EntityInputHandler, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollDelta, ScrollWheelEvent, SharedString, Task, UTF16Selection, Window, div,
    prelude::*, px, size,
};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Minimum pointer movement (in px) from `mouse_down` before a click-hold promotes
/// into a drag selection that enters Visual mode.
const DRAG_SELECT_THRESHOLD_PX: f32 = 4.0;

/// Distance (in px) from the top/bottom viewport edge where drag auto-scroll begins.
const DRAG_AUTOSCROLL_EDGE_PX: f32 = 40.0;

/// Tick interval for smooth, bounded drag auto-scrolling (active ONLY while dragging
/// in/beyond the top or bottom edge zone; zero idle timers).
const DRAG_AUTOSCROLL_TICK_MS: u64 = 16;

/// Drag auto-scroll speed (lines/sec) when just entering the top/bottom edge zone.
const DRAG_AUTOSCROLL_MIN_LINES_PER_SEC: f32 = 12.0;

/// Drag auto-scroll speed (lines/sec) right at the top/bottom viewport border.
const DRAG_AUTOSCROLL_EDGE_LINES_PER_SEC: f32 = 45.0;

/// Maximum drag auto-scroll speed (lines/sec) when dragging past the window border.
const DRAG_AUTOSCROLL_MAX_LINES_PER_SEC: f32 = 75.0;

fn exceeds_drag_threshold(origin: Point<Pixels>, current: Point<Pixels>) -> bool {
    let dx = f32::from(current.x) - f32::from(origin.x);
    let dy = f32::from(current.y) - f32::from(origin.y);
    (dx * dx + dy * dy) >= DRAG_SELECT_THRESHOLD_PX * DRAG_SELECT_THRESHOLD_PX
}

fn drag_autoscroll_speed(depth: f32, edge: f32, line_height_px: f32) -> f32 {
    let edge = edge.max(1.0);
    let lh = line_height_px.max(14.0);
    let lines_per_sec = if depth <= edge {
        let t = (depth / edge).clamp(0.0, 1.0);
        // Linear ramp from 12 lines/s to 45 lines/s at the viewport edge.
        DRAG_AUTOSCROLL_MIN_LINES_PER_SEC
            + (DRAG_AUTOSCROLL_EDGE_LINES_PER_SEC - DRAG_AUTOSCROLL_MIN_LINES_PER_SEC) * t
    } else {
        // Smooth ramp outside the viewport, capped at 75 lines/s so scrolling stays controllable.
        let extra = ((depth - edge) / 100.0).clamp(0.0, 1.0);
        DRAG_AUTOSCROLL_EDGE_LINES_PER_SEC
            + (DRAG_AUTOSCROLL_MAX_LINES_PER_SEC - DRAG_AUTOSCROLL_EDGE_LINES_PER_SEC) * extra
    };
    lines_per_sec * lh
}

/// Computes signed vertical auto-scroll velocity (px/s) while drag-selecting near or
/// beyond the top/bottom edge of the editor viewport. Returns `0.0` inside the safe interior.
fn drag_autoscroll_velocity_px_per_sec(
    mouse_y: f32,
    bounds_top: f32,
    bounds_height: f32,
    line_height_px: f32,
) -> f32 {
    if bounds_height <= 1.0 {
        return 0.0;
    }
    let edge = DRAG_AUTOSCROLL_EDGE_PX.min(bounds_height * 0.25);
    let top_zone_end = bounds_top + edge;
    let bottom_zone_start = bounds_top + bounds_height - edge;

    if mouse_y < top_zone_end {
        let depth = top_zone_end - mouse_y;
        -drag_autoscroll_speed(depth, edge, line_height_px)
    } else if mouse_y > bottom_zone_start {
        let depth = mouse_y - bottom_zone_start;
        drag_autoscroll_speed(depth, edge, line_height_px)
    } else {
        0.0
    }
}

/// Adapter connecting `ccw_core::vim::MotionLayout` to GPUI's `ParagraphLayoutCache`
/// so soft-wrapped visual `j`/`k` and viewport `H`/`M`/`L` motions stay exact.
struct GpuiMotionLayout<'a> {
    cache: &'a mut ParagraphLayoutCache,
    markdown: &'a MarkdownDocument,
    focus_range: Option<Range<usize>>,
    proof_diagnostics: &'a [ProofDiagnostic],
    render_markdown: bool,
    active_reveal: Option<ActiveReveal>,
    visible_doc_top: f32,
    visible_doc_bottom: f32,
    viewport_height: f32,
    window: &'a Window,
}

impl MotionLayout for GpuiMotionLayout<'_> {
    fn move_visual_lines(
        &mut self,
        buffer: &TextBuffer,
        byte_offset: usize,
        delta_visual_lines: isize,
        desired_x: Option<f32>,
    ) -> (usize, f32) {
        let ctx = LayoutContext {
            buffer,
            markdown: self.markdown,
            focus_range: self.focus_range.as_ref(),
            proof_diagnostics: self.proof_diagnostics,
            render_markdown: self.render_markdown,
            active_reveal: self.active_reveal.as_ref(),
        };
        self.cache.move_vertical_visual(
            byte_offset,
            delta_visual_lines,
            desired_x,
            ctx,
            self.window,
        )
    }

    fn viewport_line_range(&self, _buffer: &TextBuffer) -> (usize, usize) {
        self.cache
            .viewport_logical_line_range(self.visible_doc_top, self.visible_doc_bottom)
    }

    fn viewport_rows(&self) -> usize {
        ((self.viewport_height / self.cache.line_height_px().max(1.0)).floor() as usize).max(1)
    }
}

pub struct EditorView {
    pub buffer: TextBuffer,
    pub vim: VimEngine,
    pub markdown_cache: MarkdownCache,
    pub layout_cache: ParagraphLayoutCache,
    pub focus_handle: FocusHandle,
    pub scroll_y: f32,
    pub viewport_height: f32,
    pub last_bounds: Bounds<Pixels>,
    pub last_prose_origin_x: f32,
    pub last_top_padding: f32,
    pub needs_typewriter_align: bool,
    pub pending_scroll_cmd: Option<ScrollCommand>,
    is_selecting: bool,
    drag_active: bool,
    drag_anchor: usize,
    drag_origin_pos: Option<Point<Pixels>>,
    last_drag_pos: Option<Point<Pixels>>,
    drag_autoscroll_task: Option<Task<()>>,
    desired_x: Option<f32>,
    marked_range: Option<Range<usize>>,
    last_click_time: Option<Instant>,
    last_click_pos: Option<Point<Pixels>>,
    click_count: u8,
    autosave_task: Option<Task<()>>,
    transient_notice: Option<TransientNotice>,
    notice_hide_task: Option<Task<()>>,
    left_pane: PaneController,
    right_pane: PaneController,
    left_hide_task: Option<Task<()>>,
    right_hide_task: Option<Task<()>>,
    /// True while a Library drag holds the left pane open (GPUI reports hover as left during drags).
    left_drag_locked: bool,
    resizing_pane: Option<PaneSide>,
    library_pane: Entity<LibraryPane>,
    tools_pane: Entity<ToolsPane>,
    quick_switcher: Option<Entity<QuickSwitcherModal>>,
    proof_quick_fix: Option<Entity<ProofQuickFixModal>>,
    settings_modal: Option<Entity<SettingsModal>>,
    external_conflict: Option<PathBuf>,
    pub proof_report: ProofReport,
    proof_ignored: HashSet<IgnoreKey>,
    proof_generation: Arc<AtomicU64>,
    proof_task: Option<Task<()>>,
    proof_stale: bool,
    selected_proof_highlight: Option<Range<usize>>,
    // Inline hover / Option (Alt) cursor proofing popover state
    hovered_proof_target: Option<(Range<usize>, Bounds<Pixels>)>,
    proof_hover_show_task: Option<Task<()>>,
    proof_hover_hide_task: Option<Task<()>>,
    proof_hover_popover: Option<HoverProofPopoverState>,
    alt_modifier_down: bool,
    alt_pressed_while_popover_open: bool,
    alt_hover_used_key: bool,
    stats: DocumentStats,
    stats_task: Option<Task<()>>,
    stats_dirty: bool,
    // Comments & Archive state
    pub comments: DocumentComments,
    comments_dirty: bool,
    selected_comment_id: Option<String>,
    show_resolved_comments: bool,
    archive_index: ArchiveIndex,
    active_doc_vault: Option<(Vault, String)>,
    active_doc_key: Option<String>,
}

impl EditorView {
    pub fn new(buffer: TextBuffer, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);

        // Flush pending edits on blur, and keep traffic lights hidden across window state changes.
        cx.observe_window_activation(window, |view, window, cx| {
            crate::macos::hide_window_chrome(window);
            if !window.is_window_active() {
                view.flush_save();
            } else if view.layout_cache.invalidate_image_previews() {
                cx.notify();
            }
        })
        .detach();

        cx.observe_window_bounds(window, |_view, window, cx| {
            crate::macos::hide_window_chrome(window);
            let vp = window.viewport_size();
            let w = f32::from(vp.width);
            let h = f32::from(vp.height);
            if w >= 320.0 && h >= 240.0 {
                let state = &mut cx.global_mut::<AppStateGlobal>().0;
                state.window_width_px = w;
                state.window_height_px = h;
            }
        })
        .detach();

        let editor_cfg = &cx.global::<AppConfigGlobal>().0.editor;
        let vim_config = VimConfig {
            visual_line_motions: editor_cfg.visual_line_motions,
            checklist_toggle_key: editor_cfg.checklist_toggle_char(),
            ..VimConfig::default()
        };
        let state = &cx.global::<AppStateGlobal>().0;
        let left_pane = PaneController::new(PaneSide::Left, state.left_pane_width_px);
        let right_pane = PaneController::new(PaneSide::Right, state.right_pane_width_px);

        let initial_path = buffer.path().map(Path::to_path_buf);
        let library_pane = cx.new(|cx| LibraryPane::new(initial_path, cx));
        let tools_pane = cx.new(ToolsPane::new);

        // Subscribe to Library pane events.
        cx.subscribe_in(
            &library_pane,
            window,
            |this, _pane, event, window, cx| match event {
                LibraryEvent::OpenNote { path, new_window } => {
                    // Only Markdown notes are loaded as text; binary assets (images) never are.
                    if !path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(is_markdown_file_name)
                    {
                        this.show_transient_notice(
                            TransientNotice::Status(StatusMessage::info(
                                "Only Markdown notes open in the editor",
                            )),
                            cx,
                        );
                        return;
                    }
                    if *new_window {
                        let vault_store = cx.global::<AppVaultStore>().0.clone();
                        vault_store.update(cx, |s, cx| s.record_opened_path(path, cx));
                        let path = path.clone();
                        gpui::App::defer(cx, move |cx| {
                            crate::open_path_in_new_window(path, cx);
                        });
                    } else {
                        this.open_file_in_current_window(path.clone(), window, cx);
                    }
                }
                LibraryEvent::ReturnFocusToEditor => {
                    this.focus_handle.focus(window);
                    cx.notify();
                }
                LibraryEvent::InteractionLockChanged(locked) => {
                    let locked = *locked || this.left_drag_locked;
                    let effect = this.left_pane.set_interaction_lock(locked);
                    this.handle_pane_effect(PaneSide::Left, effect, window, cx);
                }
                LibraryEvent::StatusNotice(msg) => {
                    this.show_transient_notice(TransientNotice::Status(msg.clone()), cx);
                }
            },
        )
        .detach();

        // Subscribe to Right Tools pane events.
        cx.subscribe_in(
            &tools_pane,
            window,
            |this, _pane, event, window, cx| match event {
                ToolsEvent::ReturnFocusToEditor => {
                    this.focus_handle.focus(window);
                    cx.notify();
                }
                ToolsEvent::InteractionLockChanged(locked) => {
                    let effect = this.right_pane.set_interaction_lock(*locked);
                    this.handle_pane_effect(PaneSide::Right, effect, window, cx);
                }
                ToolsEvent::TabActivated(tab) => match tab {
                    RightTab::Archive | RightTab::Comments => {
                        this.refresh_doc_archives_from_disk(cx);
                    }
                    RightTab::Stats => {
                        if this.stats_dirty {
                            this.schedule_stats(true, cx);
                        }
                    }
                    RightTab::Proof => {
                        if this.proof_stale {
                            this.schedule_proof(true, cx);
                        }
                    }
                },
                ToolsEvent::JumpToSpan {
                    byte_range,
                    focus_editor,
                } => {
                    let from_proof = this.tools_pane.read(cx).active_tab() == RightTab::Proof;
                    this.jump_to_span(byte_range.clone(), from_proof, *focus_editor, window, cx);
                }
                ToolsEvent::ApplySuggestion {
                    byte_range,
                    suggestion,
                } => {
                    this.apply_proof_suggestion(
                        byte_range.clone(),
                        suggestion.clone(),
                        false,
                        window,
                        cx,
                    );
                }
                ToolsEvent::IgnoreOnce(key) => {
                    this.ignore_proof_once(key.clone(), cx);
                }
                ToolsEvent::Unignore(key) => {
                    this.unignore_proof(key.clone(), cx);
                }
                ToolsEvent::ResetIgnored => {
                    let msg = this.reset_proof_ignores(cx);
                    this.show_transient_notice(TransientNotice::Status(msg), cx);
                }
                ToolsEvent::AddToDictionary(word) => {
                    let msg = this.add_word_to_dictionary(word.clone(), cx);
                    this.show_transient_notice(TransientNotice::Status(msg), cx);
                }
                ToolsEvent::ToggleProofEnabled => {
                    this.toggle_proof_enabled(cx);
                }
                ToolsEvent::ToggleInlineUnderlines => {
                    this.toggle_inline_underlines(cx);
                }
                ToolsEvent::SelectedDiagnosticChanged(range) => {
                    this.selected_proof_highlight = range.clone();
                    cx.notify();
                }
                ToolsEvent::RequestStartComment => {
                    if let Some(notice) = this.start_new_comment_composer(false, window, cx) {
                        this.show_transient_notice(notice, cx);
                    }
                }
                ToolsEvent::CreateComment { byte_range, body } => {
                    this.create_comment(byte_range.clone(), body.clone(), cx);
                }
                ToolsEvent::EditComment { id, body } => {
                    this.edit_comment(id.clone(), body.clone(), cx);
                }
                ToolsEvent::ToggleResolveComment(id) => {
                    this.toggle_resolve_comment(id.clone(), cx);
                }
                ToolsEvent::DeleteComment(id) => {
                    this.delete_comment(id.clone(), cx);
                }
                ToolsEvent::SelectedCommentChanged(id) => {
                    this.selected_comment_id = id.clone();
                    cx.notify();
                }
                ToolsEvent::ShowResolvedCommentsChanged(show) => {
                    this.show_resolved_comments = *show;
                    cx.notify();
                }
                ToolsEvent::CreateSnapshot { label } => {
                    let notice = this.create_snapshot(label.clone(), cx);
                    this.show_transient_notice(notice, cx);
                }
                ToolsEvent::CreateSnippet { label } => {
                    let notice = this.create_snippet(false, label.clone(), cx);
                    this.show_transient_notice(notice, cx);
                }
                ToolsEvent::RequestArchivePreview { is_snapshot, id } => {
                    this.preview_archive_item(*is_snapshot, id.clone(), cx);
                }
                ToolsEvent::CloneSnapshot { id, desired_name } => {
                    this.clone_snapshot(id.clone(), desired_name.clone(), cx);
                }
                ToolsEvent::RestoreSnapshot {
                    id,
                    create_safety_snapshot,
                } => {
                    this.restore_snapshot(id.clone(), *create_safety_snapshot, window, cx);
                }
                ToolsEvent::InsertSnippet(id) => {
                    this.insert_snippet(id.clone(), window, cx);
                }
                ToolsEvent::CopySnippet(id) => {
                    this.copy_snippet(id.clone(), cx);
                }
                ToolsEvent::RenameArchiveLabel {
                    is_snapshot,
                    id,
                    label,
                } => {
                    this.rename_archive_label(*is_snapshot, id.clone(), label.clone(), cx);
                }
                ToolsEvent::DeleteArchiveItem { is_snapshot, id } => {
                    this.delete_archive_item(*is_snapshot, id.clone(), cx);
                }
            },
        )
        .detach();

        // Subscribe to global VaultStore FSEvents / rename / delete broadcasts.
        let vault_store = cx.global::<AppVaultStore>().0.clone();
        cx.subscribe(&vault_store, |this, _store, event, cx| match event {
            VaultStoreEvent::FileModified(path) => {
                this.handle_external_file_modified(path, cx);
            }
            VaultStoreEvent::FileRemoved(path) => {
                this.handle_external_file_removed(path, cx);
            }
            VaultStoreEvent::EntryMoved { old_path, new_path } => {
                this.handle_entry_moved(old_path, new_path, cx);
            }
            VaultStoreEvent::VaultSwitched => {
                this.load_doc_comments_and_archives(cx);
                this.layout_cache.invalidate_image_previews();
                this.schedule_proof(true, cx);
                cx.notify();
            }
            VaultStoreEvent::TreeUpdated => {
                this.layout_cache.invalidate_image_previews();
                cx.notify();
            }
        })
        .detach();

        let mut markdown_cache = MarkdownCache::new();
        markdown_cache.sync(&buffer);

        let mut view = Self {
            buffer,
            vim: VimEngine::new(vim_config),
            markdown_cache,
            layout_cache: ParagraphLayoutCache::new(),
            focus_handle,
            scroll_y: 0.0,
            viewport_height: 760.0,
            last_bounds: Bounds::default(),
            last_prose_origin_x: 0.0,
            last_top_padding: 0.0,
            needs_typewriter_align: true,
            pending_scroll_cmd: None,
            is_selecting: false,
            drag_active: false,
            drag_anchor: 0,
            drag_origin_pos: None,
            last_drag_pos: None,
            drag_autoscroll_task: None,
            desired_x: None,
            marked_range: None,
            last_click_time: None,
            last_click_pos: None,
            click_count: 0,
            autosave_task: None,
            transient_notice: None,
            notice_hide_task: None,
            left_pane,
            right_pane,
            left_hide_task: None,
            right_hide_task: None,
            left_drag_locked: false,
            resizing_pane: None,
            library_pane,
            tools_pane,
            quick_switcher: None,
            proof_quick_fix: None,
            settings_modal: None,
            external_conflict: None,
            proof_report: ProofReport::default(),
            proof_ignored: HashSet::new(),
            proof_generation: Arc::new(AtomicU64::new(0)),
            proof_task: None,
            proof_stale: true,
            selected_proof_highlight: None,
            hovered_proof_target: None,
            proof_hover_show_task: None,
            proof_hover_hide_task: None,
            proof_hover_popover: None,
            alt_modifier_down: false,
            alt_pressed_while_popover_open: false,
            alt_hover_used_key: false,
            stats: DocumentStats::default(),
            stats_task: None,
            stats_dirty: true,
            comments: DocumentComments::default(),
            comments_dirty: false,
            selected_comment_id: None,
            show_resolved_comments: false,
            archive_index: ArchiveIndex::default(),
            active_doc_vault: None,
            active_doc_key: None,
        };
        view.load_doc_comments_and_archives_inner(false, cx);
        if view.should_run_proof_now(cx) {
            view.schedule_proof(true, cx);
        }
        view.schedule_stats(true, cx);
        view
    }

    pub fn selected_comment_id(&self) -> Option<&str> {
        self.selected_comment_id.as_deref()
    }

    fn resolve_doc_vault_and_rel(&self, cx: &Context<Self>) -> Option<(Vault, String)> {
        let path = self.buffer.path()?;
        if let Some(active_vault) = cx.global::<AppVaultStore>().0.read(cx).vault()
            && let Some(rel) = active_vault.rel_path_of(path)
        {
            return Some((active_vault, rel));
        }
        let cfg = &cx.global::<AppConfigGlobal>().0;
        let entry = find_vault_containing_path(cfg, path)?;
        let vault = Vault::new(&entry.path);
        let rel = vault.rel_path_of(path)?;
        Some((vault, rel))
    }

    fn ensure_doc_vault_and_key(
        &mut self,
        cx: &Context<Self>,
    ) -> Result<(Vault, String, String), String> {
        let Some((vault, rel)) = self.resolve_doc_vault_and_rel(cx) else {
            return Err("Open or save this note inside a vault first".to_string());
        };
        let key = vault
            .get_or_create_doc_key(&rel)
            .map_err(|e| format!("Failed to allocate doc-key: {e}"))?;
        self.active_doc_vault = Some((vault.clone(), rel.clone()));
        self.active_doc_key = Some(key.clone());
        Ok((vault, rel, key))
    }

    fn load_doc_comments_and_archives(&mut self, cx: &mut Context<Self>) {
        self.load_doc_comments_and_archives_inner(true, cx);
    }

    fn load_doc_comments_and_archives_inner(&mut self, emit_events: bool, cx: &mut Context<Self>) {
        self.comments_dirty = false;
        self.selected_comment_id = None;
        self.active_doc_vault = self.resolve_doc_vault_and_rel(cx);
        self.active_doc_key = None;

        let (has_vault, rel_opt) = match &self.active_doc_vault {
            Some((vault, rel)) => {
                let doc_key = vault.doc_key_for_path(rel).ok().flatten();
                self.active_doc_key = doc_key.clone();
                if let Some(key) = doc_key {
                    let sidecar = load_comments_sidecar(vault, &key).unwrap_or_default();
                    self.comments = DocumentComments::from_sidecar(sidecar, &self.buffer);
                    self.archive_index = load_archive_index(vault, &key).unwrap_or_default();
                    self.proof_ignored = load_proof_ignores(vault, &key).unwrap_or_default();
                } else {
                    self.comments = DocumentComments::new();
                    self.archive_index = ArchiveIndex::default();
                    self.proof_ignored.clear();
                }
                (true, Some(rel.clone()))
            }
            None => {
                self.comments = DocumentComments::new();
                self.archive_index = ArchiveIndex::default();
                self.proof_ignored.clear();
                (false, None)
            }
        };

        let comments_snapshot = self.comments.clone();
        let archive_snapshot = self.archive_index.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.sync_document_data(
                has_vault,
                rel_opt,
                Some(comments_snapshot),
                archive_snapshot,
                emit_events,
                cx,
            );
        });
    }

    /// Re-read the active document's `<doc-key>` and archive index (plus comments when not
    /// locally dirty) directly from disk without disturbing active prompts on the same document.
    fn refresh_doc_archives_from_disk(&mut self, cx: &mut Context<Self>) {
        self.active_doc_vault = self.resolve_doc_vault_and_rel(cx);
        let (has_vault, rel_opt, refreshed_comments) = match &self.active_doc_vault {
            Some((vault, rel)) => {
                let doc_key = vault.doc_key_for_path(rel).ok().flatten();
                self.active_doc_key = doc_key.clone();
                if let Some(key) = doc_key {
                    self.archive_index = load_archive_index(vault, &key).unwrap_or_default();
                    let comments_opt = if !self.comments_dirty {
                        let sidecar = load_comments_sidecar(vault, &key).unwrap_or_default();
                        self.comments = DocumentComments::from_sidecar(sidecar, &self.buffer);
                        Some(self.comments.clone())
                    } else {
                        None
                    };
                    (true, Some(rel.clone()), comments_opt)
                } else {
                    self.archive_index = ArchiveIndex::default();
                    (true, Some(rel.clone()), None)
                }
            }
            None => {
                self.active_doc_key = None;
                self.archive_index = ArchiveIndex::default();
                (false, None, None)
            }
        };

        let archive_snapshot = self.archive_index.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.sync_document_data(
                has_vault,
                rel_opt,
                refreshed_comments,
                archive_snapshot,
                true,
                cx,
            );
        });
    }

    fn sync_comments_with_buffer(&mut self, cx: &mut Context<Self>) {
        if self.comments.is_empty() {
            return;
        }
        if self.comments.sync_with_buffer(&self.buffer) {
            self.comments_dirty = true;
            let snapshot = self.comments.clone();
            let sel = self.selected_comment_id.clone();
            self.tools_pane.update(cx, |pane, cx| {
                pane.set_comments(snapshot, sel, cx);
            });
        }
    }

    fn persist_comments_if_dirty(&mut self) {
        if !self.comments_dirty {
            return;
        }
        if let (Some((vault, _)), Some(doc_key)) = (&self.active_doc_vault, &self.active_doc_key) {
            let sidecar = self.comments.to_sidecar(&self.buffer);
            if save_comments_sidecar(vault, doc_key, &sidecar).is_ok() {
                self.comments_dirty = false;
            }
        }
    }

    fn start_new_comment_composer(
        &mut self,
        from_visual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TransientNotice> {
        if self.resolve_doc_vault_and_rel(cx).is_none() {
            return Some(TransientNotice::Status(StatusMessage::error(
                "Save this note inside a vault to add comments",
            )));
        }

        let target_range = if from_visual {
            self.vim
                .last_visual_byte_range()
                .filter(|r| r.start < r.end && r.end <= self.buffer.len_bytes())
                .or_else(|| default_line_anchor_range(&self.buffer, self.buffer.cursor()))
        } else {
            self.vim
                .active_visual_byte_range(&self.buffer)
                .filter(|r| r.start < r.end && r.end <= self.buffer.len_bytes())
                .or_else(|| default_line_anchor_range(&self.buffer, self.buffer.cursor()))
        };

        let Some(range) = target_range else {
            return Some(TransientNotice::Status(StatusMessage::info(
                "Select text or move to a non-empty line to add a comment",
            )));
        };

        let excerpt = self.buffer.slice_bytes(range.clone());
        let line_1based = self.buffer.byte_to_line(range.start) + 1;

        self.tools_pane.update(cx, |pane, cx| {
            pane.set_active_tab(RightTab::Comments, cx);
            pane.begin_new_comment(range, excerpt, line_1based, window, cx);
        });
        self.apply_pane_event(PaneSide::Right, PaneEvent::OpenByCommand, window, cx);
        None
    }

    fn create_comment(&mut self, byte_range: Range<usize>, body: String, cx: &mut Context<Self>) {
        let (vault, _rel, doc_key) = match self.ensure_doc_vault_and_key(cx) {
            Ok(v) => v,
            Err(err) => {
                self.show_transient_notice(TransientNotice::Status(StatusMessage::error(err)), cx);
                return;
            }
        };

        let Some(new_id) = self.comments.add_comment(&self.buffer, byte_range, body) else {
            return;
        };
        let sidecar = self.comments.to_sidecar(&self.buffer);
        if let Err(err) = save_comments_sidecar(&vault, &doc_key, &sidecar) {
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::error(format!(
                    "Failed to save comment: {err}"
                ))),
                cx,
            );
            return;
        }
        self.comments_dirty = false;
        self.selected_comment_id = Some(new_id.clone());
        let snapshot = self.comments.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_comments(snapshot, Some(new_id), cx);
        });
        self.show_transient_notice(
            TransientNotice::Status(StatusMessage::info("Comment added")),
            cx,
        );
    }

    fn edit_comment(&mut self, id: String, body: String, cx: &mut Context<Self>) {
        if !self.comments.update_body(&id, body) {
            return;
        }
        self.comments_dirty = true;
        self.persist_comments_if_dirty();
        let snapshot = self.comments.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_comments(snapshot, Some(id), cx);
        });
        self.show_transient_notice(
            TransientNotice::Status(StatusMessage::info("Comment updated")),
            cx,
        );
    }

    fn toggle_resolve_comment(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(now_resolved) = self.comments.toggle_resolved(&id) else {
            return;
        };
        self.comments_dirty = true;
        self.persist_comments_if_dirty();
        let snapshot = self.comments.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_comments(snapshot, Some(id), cx);
        });
        let msg = if now_resolved {
            "Comment resolved"
        } else {
            "Comment reopened"
        };
        self.show_transient_notice(TransientNotice::Status(StatusMessage::info(msg)), cx);
    }

    fn delete_comment(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.comments.delete_comment(&id) {
            return;
        }
        if self.selected_comment_id.as_deref() == Some(id.as_str()) {
            self.selected_comment_id = None;
        }
        self.comments_dirty = true;
        self.persist_comments_if_dirty();
        let snapshot = self.comments.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_comments(snapshot, None, cx);
        });
        self.show_transient_notice(
            TransientNotice::Status(StatusMessage::info("Comment deleted")),
            cx,
        );
    }

    fn create_snapshot(
        &mut self,
        label: Option<String>,
        cx: &mut Context<Self>,
    ) -> TransientNotice {
        let (vault, _rel, doc_key) = match self.ensure_doc_vault_and_key(cx) {
            Ok(v) => v,
            Err(err) => return TransientNotice::Status(StatusMessage::error(err)),
        };
        let content = self.buffer.text();
        match save_file_snapshot(&vault, &doc_key, &content, label.as_deref()) {
            Ok((entry, index)) => {
                self.archive_index = index.clone();
                self.tools_pane.update(cx, |pane, cx| {
                    pane.set_archive_index(index, cx);
                });
                let msg = match entry.label {
                    Some(lbl) => format!("Saved snapshot '{lbl}'"),
                    None => "Saved document snapshot".to_string(),
                };
                TransientNotice::Status(StatusMessage::info(msg))
            }
            Err(err) => {
                TransientNotice::Status(StatusMessage::error(format!("Snapshot failed: {err}")))
            }
        }
    }

    fn create_snippet(
        &mut self,
        from_visual: bool,
        label: Option<String>,
        cx: &mut Context<Self>,
    ) -> TransientNotice {
        let (vault, _rel, doc_key) = match self.ensure_doc_vault_and_key(cx) {
            Ok(v) => v,
            Err(err) => return TransientNotice::Status(StatusMessage::error(err)),
        };

        let target_range = if from_visual {
            self.vim
                .last_visual_byte_range()
                .filter(|r| r.start < r.end && r.end <= self.buffer.len_bytes())
        } else {
            self.vim
                .active_visual_byte_range(&self.buffer)
                .filter(|r| r.start < r.end && r.end <= self.buffer.len_bytes())
                .or_else(|| default_line_anchor_range(&self.buffer, self.buffer.cursor()))
        };

        let Some(range) = target_range else {
            return TransientNotice::Status(StatusMessage::error(
                "Select text (or move to a non-empty line) to archive a snippet",
            ));
        };

        let content = self.buffer.slice_bytes(range.clone());
        let start_line = self.buffer.byte_to_line(range.start) + 1;
        let end_line = self.buffer.byte_to_line(range.end.saturating_sub(1)) + 1;

        match save_selection_snippet(
            &vault,
            &doc_key,
            &content,
            start_line,
            end_line,
            label.as_deref(),
        ) {
            Ok((entry, index)) => {
                self.archive_index = index.clone();
                self.tools_pane.update(cx, |pane, cx| {
                    pane.set_archive_index(index, cx);
                });
                let msg = match entry.label {
                    Some(lbl) => format!("Archived selection '{lbl}'"),
                    None => format!("Archived selection ({})", entry.line_range_label()),
                };
                TransientNotice::Status(StatusMessage::info(msg))
            }
            Err(err) => TransientNotice::Status(StatusMessage::error(format!(
                "Selection archive failed: {err}"
            ))),
        }
    }

    fn preview_archive_item(&mut self, is_snapshot: bool, id: String, cx: &mut Context<Self>) {
        let (Some((vault, _)), Some(doc_key)) = (&self.active_doc_vault, &self.active_doc_key)
        else {
            return;
        };

        let preview = if is_snapshot {
            let Some(entry) = self.archive_index.snapshots.iter().find(|s| s.id == id) else {
                return;
            };
            match read_snapshot_content(vault, doc_key, entry) {
                Ok(content) => Some(ArchivePreview {
                    is_snapshot: true,
                    id,
                    title: entry.display_title(),
                    meta: format!("{}w · {}L", entry.word_count, entry.line_count),
                    content,
                }),
                Err(err) => {
                    self.show_transient_notice(
                        TransientNotice::Status(StatusMessage::error(format!(
                            "Preview failed: {err}"
                        ))),
                        cx,
                    );
                    None
                }
            }
        } else {
            let Some(entry) = self.archive_index.snippets.iter().find(|s| s.id == id) else {
                return;
            };
            match read_snippet_content(vault, doc_key, entry) {
                Ok(content) => Some(ArchivePreview {
                    is_snapshot: false,
                    id,
                    title: entry.display_title(),
                    meta: format!("{} · {}w", entry.line_range_label(), entry.word_count),
                    content,
                }),
                Err(err) => {
                    self.show_transient_notice(
                        TransientNotice::Status(StatusMessage::error(format!(
                            "Preview failed: {err}"
                        ))),
                        cx,
                    );
                    None
                }
            }
        };

        if let Some(prev) = preview {
            self.tools_pane.update(cx, |pane, cx| {
                pane.set_archive_preview(Some(prev), cx);
            });
        }
    }

    fn clone_snapshot(&mut self, id: String, desired_name: Option<String>, cx: &mut Context<Self>) {
        let (Some((vault, rel)), Some(doc_key)) =
            (self.active_doc_vault.clone(), self.active_doc_key.clone())
        else {
            return;
        };
        let Some(entry) = self
            .archive_index
            .snapshots
            .iter()
            .find(|s| s.id == id)
            .cloned()
        else {
            return;
        };

        match clone_snapshot_to_new_file(&vault, &doc_key, &rel, &entry, desired_name.as_deref()) {
            Ok(new_path) => {
                let store = cx.global::<AppVaultStore>().0.clone();
                store.update(cx, |s, cx| s.rescan(cx));
                let display = vault
                    .rel_path_of(&new_path)
                    .unwrap_or_else(|| new_path.display().to_string());
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::info(format!("Cloned to {display}"))),
                    cx,
                );
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!("Clone failed: {err}"))),
                    cx,
                );
            }
        }
    }

    fn restore_snapshot(
        &mut self,
        id: String,
        create_safety_snapshot: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some((vault, _)), Some(doc_key)) =
            (self.active_doc_vault.clone(), self.active_doc_key.clone())
        else {
            return;
        };
        let Some(entry) = self
            .archive_index
            .snapshots
            .iter()
            .find(|s| s.id == id)
            .cloned()
        else {
            return;
        };

        let _ = self.vim.enter_normal_mode(&mut self.buffer);
        match restore_snapshot_to_buffer(
            &vault,
            &doc_key,
            &mut self.buffer,
            &entry,
            create_safety_snapshot,
        ) {
            Ok((safety, updated_index)) => {
                self.archive_index = updated_index.clone();
                self.comments.reanchor_all(&self.buffer);
                self.comments_dirty = !self.comments.is_empty();
                let comments_snap = self.comments.clone();
                self.tools_pane.update(cx, |pane, cx| {
                    pane.set_archive_index(updated_index, cx);
                    pane.set_comments(comments_snap, None, cx);
                });
                self.after_edit(cx);
                self.focus_handle.focus(window);
                let msg = if safety.is_some() {
                    "Restored snapshot (safety backup saved; press u to undo)"
                } else {
                    "Restored snapshot (press u to undo)"
                };
                self.show_transient_notice(TransientNotice::Status(StatusMessage::info(msg)), cx);
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!("Restore failed: {err}"))),
                    cx,
                );
            }
        }
    }

    fn insert_snippet(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((vault, _)), Some(doc_key)) = (&self.active_doc_vault, &self.active_doc_key)
        else {
            return;
        };
        let Some(entry) = self
            .archive_index
            .snippets
            .iter()
            .find(|s| s.id == id)
            .cloned()
        else {
            return;
        };
        match read_snippet_content(vault, doc_key, &entry) {
            Ok(content) => {
                let _ = self.vim.enter_normal_mode(&mut self.buffer);
                self.buffer.end_edit_group();
                self.buffer.insert_at_selection(&content);
                self.buffer.end_edit_group();
                self.after_edit(cx);
                self.focus_handle.focus(window);
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::info("Inserted snippet at cursor")),
                    cx,
                );
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!("Insert failed: {err}"))),
                    cx,
                );
            }
        }
    }

    fn copy_snippet(&mut self, id: String, cx: &mut Context<Self>) {
        let (Some((vault, _)), Some(doc_key)) = (&self.active_doc_vault, &self.active_doc_key)
        else {
            return;
        };
        let Some(entry) = self.archive_index.snippets.iter().find(|s| s.id == id) else {
            return;
        };
        match read_snippet_content(vault, doc_key, entry) {
            Ok(content) => {
                cx.write_to_clipboard(ClipboardItem::new_string(content));
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::info("Copied snippet to clipboard")),
                    cx,
                );
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!("Copy failed: {err}"))),
                    cx,
                );
            }
        }
    }

    fn rename_archive_label(
        &mut self,
        is_snapshot: bool,
        id: String,
        label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (Some((vault, _)), Some(doc_key)) = (&self.active_doc_vault, &self.active_doc_key)
        else {
            return;
        };
        let res = if is_snapshot {
            rename_snapshot_label(vault, doc_key, &id, label.as_deref())
        } else {
            rename_snippet_label(vault, doc_key, &id, label.as_deref())
        };
        match res {
            Ok(index) => {
                self.archive_index = index.clone();
                self.tools_pane.update(cx, |pane, cx| {
                    pane.set_archive_index(index, cx);
                });
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::info("Archive label updated")),
                    cx,
                );
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!(
                        "Rename label failed: {err}"
                    ))),
                    cx,
                );
            }
        }
    }

    fn delete_archive_item(&mut self, is_snapshot: bool, id: String, cx: &mut Context<Self>) {
        let (Some((vault, _)), Some(doc_key)) = (&self.active_doc_vault, &self.active_doc_key)
        else {
            return;
        };
        let res = if is_snapshot {
            delete_snapshot(vault, doc_key, &id)
        } else {
            delete_snippet(vault, doc_key, &id)
        };
        match res {
            Ok(index) => {
                self.archive_index = index.clone();
                self.tools_pane.update(cx, |pane, cx| {
                    pane.set_archive_index(index, cx);
                });
                let msg = if is_snapshot {
                    "Snapshot deleted"
                } else {
                    "Snippet deleted"
                };
                self.show_transient_notice(TransientNotice::Status(StatusMessage::info(msg)), cx);
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!("Delete failed: {err}"))),
                    cx,
                );
            }
        }
    }

    /// Return the currently highlighted Proof diagnostic range (when browsing
    /// the Proof tab, while the `z=` quick-fix overlay is active, or while the
    /// inline hover proofing popover is visible).
    pub fn active_proof_highlight(&self) -> Option<Range<usize>> {
        if let Some(popover) = &self.proof_hover_popover {
            let range = popover.diagnostic.byte_range.clone();
            if range.end <= self.buffer.len_bytes() && range.start < range.end {
                return Some(range);
            }
        }
        if self.proof_quick_fix.is_none() && !self.right_pane.is_visible() {
            return None;
        }
        let range = self.selected_proof_highlight.clone()?;
        if range.end <= self.buffer.len_bytes() && range.start < range.end {
            Some(range)
        } else {
            None
        }
    }

    fn active_proof_slice<'a>(
        report: &'a ProofReport,
        cx: &Context<Self>,
    ) -> &'a [ProofDiagnostic] {
        let cfg = &cx.global::<AppConfigGlobal>().0.proofing;
        if cfg.enabled && cfg.inline_underlines {
            &report.diagnostics
        } else {
            &[]
        }
    }

    fn should_run_proof_now(&self, cx: &Context<Self>) -> bool {
        let cfg = &cx.global::<AppConfigGlobal>().0.proofing;
        if !cfg.enabled {
            return false;
        }
        cfg.inline_underlines
            || (self.right_pane.is_visible()
                && self.tools_pane.read(cx).active_tab() == RightTab::Proof)
    }

    fn should_run_stats_now(&self, cx: &Context<Self>) -> bool {
        self.right_pane.is_visible() && self.tools_pane.read(cx).active_tab() == RightTab::Stats
    }

    /// Carry Proof ignores across edits made since the cached report so an ignored
    /// suggestion stays suppressed when typing changes its surrounding context.
    fn sync_proof_ignores_with_buffer(&mut self, cx: &mut Context<Self>) {
        let revision = self.buffer.revision();
        if self.proof_report.revision == revision {
            return;
        }
        if self.proof_report.ignored_diagnostics.is_empty() {
            self.proof_report.revision = revision;
            return;
        }
        let Some(edits) = self.buffer.byte_edits_since(self.proof_report.revision) else {
            return;
        };
        let res = self.proof_report.remap_ignored_for_edits(
            &mut self.proof_ignored,
            &self.buffer,
            &edits,
        );
        self.proof_report.revision = revision;
        self.finish_proof_ignore_sync(res.ignored_keys_changed, res.report_changed, cx);
    }

    fn finish_proof_ignore_sync(
        &mut self,
        ignored_keys_changed: bool,
        report_changed: bool,
        cx: &mut Context<Self>,
    ) {
        if ignored_keys_changed
            && let Ok((vault, _rel, doc_key)) = self.ensure_doc_vault_and_key(cx)
        {
            let _ = save_proof_ignores(&vault, &doc_key, &self.proof_ignored);
        }
        if report_changed {
            let updated = self.proof_report.clone();
            self.tools_pane.update(cx, |pane, cx| {
                pane.set_proof_report(updated, cx);
            });
        }
    }

    /// Schedule debounced background Harper proofing (zero UI-thread blocking,
    /// generation-cancelled on every edit, deferred when neither inline underlines
    /// nor the Proof tab are active to maximize battery life in Focus & Low Power Mode).
    pub fn schedule_proof(&mut self, immediate: bool, cx: &mut Context<Self>) {
        self.sync_proof_ignores_with_buffer(cx);
        let generation = self.proof_generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.proof_task = None;

        let config = cx.global::<AppConfigGlobal>().0.proofing.clone();
        let target_doc_id = self.buffer.doc_id();
        let (rope, target_rev) = self.buffer.rope_snapshot();

        if !config.enabled {
            self.proof_stale = false;
            self.proof_report = ProofReport::empty(target_rev);
            self.selected_proof_highlight = None;
            let empty = self.proof_report.clone();
            self.tools_pane.update(cx, |pane, cx| {
                pane.set_proof_report(empty, cx);
            });
            cx.notify();
            return;
        }

        if !immediate && !self.should_run_proof_now(cx) {
            self.proof_stale = true;
            return;
        }
        self.proof_stale = false;

        self.tools_pane
            .update(cx, |pane, cx| pane.set_proof_checking(true, cx));

        let global_dict_path = cx.global::<AppPathsGlobal>().0.global_dictionary_file();
        let vault_dict_path = cx
            .global::<AppVaultStore>()
            .0
            .read(cx)
            .vault()
            .map(|v| v.dictionary_path());
        let ignored = self.proof_ignored.clone();
        let sent_ignored = ignored.clone();
        let prune_config = config.clone();
        let gen_counter = self.proof_generation.clone();
        let delay_ms = if immediate { 0 } else { config.debounce_ms };

        self.proof_task = Some(cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }
            if gen_counter.load(Ordering::Relaxed) != generation {
                return;
            }

            let bg_gen = gen_counter.clone();
            let report_opt = cx
                .background_executor()
                .spawn(async move {
                    let text = rope.to_string();
                    let global_dictionary = load_dictionary_words(&global_dict_path);
                    let vault_dictionary = vault_dict_path
                        .as_deref()
                        .map(load_dictionary_words)
                        .unwrap_or_default();
                    let request = ProofRequest {
                        text,
                        revision: target_rev,
                        config,
                        global_dictionary,
                        vault_dictionary,
                        ignored,
                    };
                    analyze_document(&request, Some((&bg_gen, generation)))
                })
                .await;

            let Some(mut report) = report_opt else {
                return;
            };

            let _ = this.update(cx, |view, cx| {
                if view.buffer.doc_id() != target_doc_id
                    || view.buffer.revision() != target_rev
                    || view.proof_generation.load(Ordering::Relaxed) != generation
                {
                    return;
                }
                if view.proof_ignored == sent_ignored {
                    if report.prune_stale_ignores(&mut view.proof_ignored, &prune_config)
                        && let Ok((vault, _rel, doc_key)) = view.ensure_doc_vault_and_key(cx)
                    {
                        let _ = save_proof_ignores(&vault, &doc_key, &view.proof_ignored);
                    }
                } else {
                    report.retain_not_ignored(&view.proof_ignored);
                }
                view.proof_report = report.clone();
                view.tools_pane.update(cx, |pane, cx| {
                    pane.set_proof_report(report, cx);
                });
                cx.notify();
            });
        }));
    }

    /// Schedule debounced background Stats computation (word/char/sentence/paragraph
    /// counts, reading time, Flesch readability, and word frequency).
    /// Deferred while the Stats tab is hidden so Focus Mode spends 0% CPU on stats.
    pub fn schedule_stats(&mut self, immediate: bool, cx: &mut Context<Self>) {
        self.stats_task = None;
        if !self.should_run_stats_now(cx) {
            self.stats_dirty = true;
            return;
        }
        self.stats_dirty = false;
        let target_doc_id = self.buffer.doc_id();
        let (rope, target_rev) = self.buffer.rope_snapshot();
        let reading_wpm = cx.global::<AppConfigGlobal>().0.editor.reading_wpm;
        let delay_ms = if immediate { 0 } else { 180 };

        self.stats_task = Some(cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }

            let stats = cx
                .background_executor()
                .spawn(async move {
                    let text = rope.to_string();
                    compute_stats(&text, target_rev, reading_wpm)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                if view.buffer.doc_id() != target_doc_id || view.buffer.revision() != target_rev {
                    return;
                }
                view.stats = stats.clone();
                view.tools_pane.update(cx, |pane, cx| {
                    pane.set_stats(stats, cx);
                });
                cx.notify();
            });
        }));
    }

    fn jump_to_span(
        &mut self,
        byte_range: Range<usize>,
        highlight_as_proof: bool,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped = self.buffer.clamp_to_char_boundary(byte_range.start);
        let _ = self.vim.enter_normal_mode(&mut self.buffer);
        self.buffer.set_cursor(clamped);
        self.desired_x = None;
        self.needs_typewriter_align = true;
        if highlight_as_proof {
            self.selected_proof_highlight = Some(byte_range);
        }
        if focus_editor {
            self.focus_handle.focus(window);
        }
        cx.notify();
    }

    fn apply_proof_suggestion(
        &mut self,
        byte_range: Range<usize>,
        suggestion: ProofSuggestion,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if byte_range.end > self.buffer.len_bytes() {
            return;
        }
        let (edit_range, replacement) = suggestion.edit_for_range(byte_range);
        let old_newlines = self
            .buffer
            .slice_bytes(edit_range.clone())
            .bytes()
            .filter(|&b| b == b'\n')
            .count() as isize;
        let new_newlines = replacement.bytes().filter(|&b| b == b'\n').count() as isize;
        let line_delta = new_newlines - old_newlines;

        let _ = self.vim.enter_normal_mode(&mut self.buffer);
        self.sync_proof_ignores_with_buffer(cx);
        self.buffer.end_edit_group();
        self.buffer.replace_range(edit_range.clone(), &replacement);
        self.buffer.end_edit_group();

        let cursor_target = self.buffer.clamp_to_char_boundary(edit_range.start);
        self.buffer.set_cursor(cursor_target);

        self.proof_report
            .apply_byte_edit(edit_range, replacement.len(), line_delta);
        let rekey = self
            .proof_report
            .rekey_ignored_from_buffer(&mut self.proof_ignored, &self.buffer);
        self.proof_report.revision = self.buffer.revision();
        if rekey.ignored_keys_changed
            && let Ok((vault, _rel, doc_key)) = self.ensure_doc_vault_and_key(cx)
        {
            let _ = save_proof_ignores(&vault, &doc_key, &self.proof_ignored);
        }
        let updated_report = self.proof_report.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_proof_report(updated_report, cx);
        });

        self.proof_quick_fix = None;
        self.dismiss_proof_hover(cx);
        if focus_editor {
            self.focus_handle.focus(window);
        }
        self.after_edit(cx);
    }

    /// Apply a proofing suggestion from the inline hover popover without interrupting
    /// the user's current Vim mode, cursor position, or scroll offset.
    fn apply_proof_suggestion_preserving_flow(
        &mut self,
        byte_range: Range<usize>,
        suggestion: ProofSuggestion,
        cx: &mut Context<Self>,
    ) {
        if byte_range.end > self.buffer.len_bytes() {
            return;
        }
        let prev_cursor = self.buffer.cursor();
        let (edit_range, replacement) = suggestion.edit_for_range(byte_range);
        let old_newlines = self
            .buffer
            .slice_bytes(edit_range.clone())
            .bytes()
            .filter(|&b| b == b'\n')
            .count() as isize;
        let new_newlines = replacement.bytes().filter(|&b| b == b'\n').count() as isize;
        let line_delta = new_newlines - old_newlines;

        self.sync_proof_ignores_with_buffer(cx);
        self.buffer.end_edit_group();
        self.buffer.replace_range(edit_range.clone(), &replacement);
        self.buffer.end_edit_group();

        let next_cursor = self.buffer.clamp_to_char_boundary(adjust_cursor_for_edit(
            prev_cursor,
            edit_range.clone(),
            replacement.len(),
        ));
        self.buffer.set_cursor(next_cursor);

        self.proof_report
            .apply_byte_edit(edit_range, replacement.len(), line_delta);
        let rekey = self
            .proof_report
            .rekey_ignored_from_buffer(&mut self.proof_ignored, &self.buffer);
        self.proof_report.revision = self.buffer.revision();
        if rekey.ignored_keys_changed
            && let Ok((vault, _rel, doc_key)) = self.ensure_doc_vault_and_key(cx)
        {
            let _ = save_proof_ignores(&vault, &doc_key, &self.proof_ignored);
        }
        let updated_report = self.proof_report.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_proof_report(updated_report, cx);
        });

        self.dismiss_proof_hover(cx);
        self.hovered_proof_target = None;
        self.sync_comments_with_buffer(cx);
        self.schedule_autosave(cx);
        self.schedule_proof(false, cx);
        self.schedule_stats(false, cx);
        cx.notify();
    }

    fn dismiss_proof_hover(&mut self, cx: &mut Context<Self>) {
        self.proof_hover_show_task = None;
        self.proof_hover_hide_task = None;
        if self.proof_hover_popover.take().is_some() {
            cx.notify();
        }
    }

    fn hit_test_proof_at_point(
        &self,
        pos: Point<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(usize, Bounds<Pixels>)> {
        let cfg = &cx.global::<AppConfigGlobal>().0.proofing;
        if !cfg.enabled || !cfg.inline_underlines || self.proof_report.is_empty() {
            return None;
        }
        if self.settings_modal.is_some()
            || self.quick_switcher.is_some()
            || self.proof_quick_fix.is_some()
            || self.is_selecting
            || self.resizing_pane.is_some()
        {
            return None;
        }
        let win_w = f32::from(window.viewport_size().width).max(1.0);
        let mx = f32::from(pos.x);
        if self.left_pane.is_visible() && mx <= self.left_pane.width_px {
            return None;
        }
        if self.right_pane.is_visible() && mx >= win_w - self.right_pane.width_px {
            return None;
        }

        let local_x = mx - self.last_prose_origin_x;
        let doc_y = f32::from(pos.y) - f32::from(self.last_bounds.origin.y) - self.last_top_padding
            + self.scroll_y;
        let line_idx = self.layout_cache.line_at_doc_y(doc_y)?;
        let line_top = self.layout_cache.line_top_y(line_idx);
        let local_y = doc_y - line_top;
        let line_range = self.buffer.line_byte_range(line_idx);

        for (diag_idx, diag) in self.proof_report.diagnostics_overlapping_range(line_range) {
            let rects = self.layout_cache.selection_rects_for_line(
                line_idx,
                &self.buffer,
                diag.byte_range.clone(),
            );
            for (rx, ry, rw, rh) in rects {
                if local_x >= rx - 2.0
                    && local_x <= rx + rw + 2.0
                    && local_y >= ry - 2.0
                    && local_y <= ry + rh + 4.0
                {
                    let screen_x = self.last_prose_origin_x + rx;
                    let screen_y = f32::from(self.last_bounds.origin.y) + self.last_top_padding
                        - self.scroll_y
                        + line_top
                        + ry;
                    return Some((
                        diag_idx,
                        Bounds::new(
                            gpui::point(px(screen_x), px(screen_y)),
                            size(px(rw), px(rh)),
                        ),
                    ));
                }
            }
        }
        None
    }

    fn anchor_rect_for_diagnostic(&self, diag: &ProofDiagnostic) -> Option<Bounds<Pixels>> {
        if diag.byte_range.end > self.buffer.len_bytes() {
            return None;
        }
        let line_idx = self.buffer.byte_to_line(diag.byte_range.start);
        let line_top = self.layout_cache.line_top_y(line_idx);
        let rects = self.layout_cache.selection_rects_for_line(
            line_idx,
            &self.buffer,
            diag.byte_range.clone(),
        );
        let (rx, ry, rw, rh) = rects.first().copied()?;
        let screen_x = self.last_prose_origin_x + rx;
        let screen_y = f32::from(self.last_bounds.origin.y) + self.last_top_padding - self.scroll_y
            + line_top
            + ry;
        Some(Bounds::new(
            gpui::point(px(screen_x), px(screen_y)),
            size(px(rw), px(rh)),
        ))
    }

    fn open_proof_hover_now(
        &mut self,
        diag_idx: usize,
        anchor_rect: Bounds<Pixels>,
        keyboard_armed: bool,
        opened_by_cursor: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(diag) = self.proof_report.diagnostics.get(diag_idx).cloned() else {
            return;
        };
        self.proof_hover_show_task = None;
        self.proof_hover_hide_task = None;

        if let Some(existing) = &mut self.proof_hover_popover
            && existing.diagnostic.byte_range == diag.byte_range
        {
            existing.anchor_rect = anchor_rect;
            if keyboard_armed {
                existing.keyboard_armed = true;
            }
            if opened_by_cursor {
                existing.opened_by_cursor = true;
            }
            cx.notify();
            return;
        }

        self.proof_hover_popover = Some(HoverProofPopoverState::new(
            diag,
            anchor_rect,
            keyboard_armed,
            opened_by_cursor,
        ));
        cx.notify();
    }

    fn schedule_proof_hover_show(
        &mut self,
        target_range: Range<usize>,
        anchor_rect: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.proof_hover_show_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_SHOW_DELAY_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                let cfg = &cx.global::<AppConfigGlobal>().0.proofing;
                if !cfg.enabled || !cfg.inline_underlines || !cfg.hover_popover {
                    return;
                }
                if view.settings_modal.is_some()
                    || view.quick_switcher.is_some()
                    || view.proof_quick_fix.is_some()
                    || view.is_selecting
                    || view
                        .proof_hover_popover
                        .as_ref()
                        .is_some_and(|p| p.opened_by_cursor)
                {
                    return;
                }
                let still_same = view
                    .hovered_proof_target
                    .as_ref()
                    .is_some_and(|(r, _)| *r == target_range);
                if !still_same {
                    return;
                }
                if let Some(diag_idx) = view
                    .proof_report
                    .diagnostics
                    .iter()
                    .position(|d| d.byte_range == target_range)
                {
                    view.open_proof_hover_now(diag_idx, anchor_rect, false, false, cx);
                }
            });
        }));
    }

    fn schedule_proof_hover_hide(&mut self, cx: &mut Context<Self>) {
        if self.proof_hover_popover.is_none() || self.proof_hover_hide_task.is_some() {
            return;
        }
        self.proof_hover_hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_HIDE_DELAY_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.proof_hover_hide_task = None;
                let should_close = view.proof_hover_popover.as_ref().is_some_and(|popover| {
                    if popover.pointer_in_popover
                        || popover.opened_by_cursor
                        || view.alt_modifier_down
                    {
                        return false;
                    }
                    let hovering_same = view
                        .hovered_proof_target
                        .as_ref()
                        .is_some_and(|(r, _)| *r == popover.diagnostic.byte_range);
                    !hovering_same
                });
                if should_close {
                    view.proof_hover_popover = None;
                    cx.notify();
                }
            });
        }));
    }

    fn handle_hover_proof_action(
        &mut self,
        action: HoverProofAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            HoverProofAction::ApplySuggestion {
                byte_range,
                suggestion,
            } => {
                self.apply_proof_suggestion_preserving_flow(byte_range, suggestion, cx);
            }
            HoverProofAction::IgnoreOnce(key) => {
                self.dismiss_proof_hover(cx);
                self.hovered_proof_target = None;
                self.ignore_proof_once(key, cx);
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::info("Ignored once")),
                    cx,
                );
            }
            HoverProofAction::AddToDictionary(word) => {
                self.dismiss_proof_hover(cx);
                self.hovered_proof_target = None;
                let msg = self.add_word_to_dictionary(word, cx);
                self.show_transient_notice(TransientNotice::Status(msg), cx);
            }
        }
        if !self.focus_handle.is_focused(window) {
            self.focus_handle.focus(window);
        }
    }

    fn handle_hover_popover_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(
            self.vim.mode(),
            VimMode::CommandLine | VimMode::Search(_) | VimMode::ConfirmSubstitute
        ) || self.vim.has_pending_input()
        {
            if self.proof_hover_popover.is_some() {
                self.dismiss_proof_hover(cx);
            }
            return false;
        }
        let Some(popover) = self.proof_hover_popover.as_mut() else {
            return false;
        };
        let mods = event.keystroke.modifiers;
        let alt_enabled = {
            let p = &cx.global::<AppConfigGlobal>().0.proofing;
            p.enabled && p.alt_cursor_popover
        };
        let active = popover.keyboard_armed || (mods.alt && alt_enabled);
        if !active {
            return false;
        }
        if mods.platform || mods.control {
            self.dismiss_proof_hover(cx);
            return false;
        }

        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                self.alt_hover_used_key = true;
                self.dismiss_proof_hover(cx);
                true
            }
            "enter" => {
                self.alt_hover_used_key = true;
                if let Some(action) = popover.action_for_index(popover.selected_index) {
                    self.handle_hover_proof_action(action, window, cx);
                } else {
                    self.dismiss_proof_hover(cx);
                }
                true
            }
            "j" | "down" | "tab" => {
                self.alt_hover_used_key = true;
                popover.keyboard_armed = true;
                popover.move_selection(1);
                cx.notify();
                true
            }
            "k" | "up" => {
                self.alt_hover_used_key = true;
                popover.keyboard_armed = true;
                popover.move_selection(-1);
                cx.notify();
                true
            }
            "i" => {
                self.alt_hover_used_key = true;
                let action = HoverProofAction::IgnoreOnce(popover.diagnostic.ignore_key());
                self.handle_hover_proof_action(action, window, cx);
                true
            }
            "a" if popover.diagnostic.can_add_to_dictionary => {
                self.alt_hover_used_key = true;
                let action =
                    HoverProofAction::AddToDictionary(popover.diagnostic.offending_text.clone());
                self.handle_hover_proof_action(action, window, cx);
                true
            }
            digit if digit.len() == 1 => {
                if let Some(d) = digit.chars().next().and_then(|c| c.to_digit(10))
                    && (1..=9).contains(&d)
                    && let Some(action) = popover.suggestion_action(d as usize)
                {
                    self.alt_hover_used_key = true;
                    self.handle_hover_proof_action(action, window, cx);
                    return true;
                }
                if !mods.alt {
                    self.dismiss_proof_hover(cx);
                }
                false
            }
            "h" | "l" | "left" | "right" if mods.alt => {
                self.alt_hover_used_key = true;
                self.dismiss_proof_hover(cx);
                false
            }
            _ => {
                // Non-popover key while Alt is not held: dismiss popover and let typing proceed.
                if !mods.alt {
                    self.dismiss_proof_hover(cx);
                }
                false
            }
        }
    }

    fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_alt = self.alt_modifier_down;
        let is_alt = event.modifiers.alt;
        self.alt_modifier_down = is_alt;

        let alt_enabled = {
            let p = &cx.global::<AppConfigGlobal>().0.proofing;
            p.enabled && p.alt_cursor_popover
        };
        if !alt_enabled {
            return;
        }
        if self.settings_modal.is_some()
            || self.quick_switcher.is_some()
            || self.proof_quick_fix.is_some()
            || !self.focus_handle.is_focused(window)
        {
            return;
        }

        // Option (Alt) press edge (without Cmd/Ctrl): open the inline popover for the
        // proofing diagnostic under the text (Vim) cursor, or prepare toggle-close if already open.
        if !was_alt && is_alt && !event.modifiers.platform && !event.modifiers.control {
            self.alt_hover_used_key = false;
            if self
                .proof_hover_popover
                .as_ref()
                .is_some_and(|p| p.keyboard_armed)
            {
                self.alt_pressed_while_popover_open = true;
                return;
            }
            self.alt_pressed_while_popover_open = false;

            let cursor = self.buffer.cursor();
            if let Some(diag_idx) = self.proof_report.diagnostic_at_cursor(cursor) {
                let diag = self.proof_report.diagnostics[diag_idx].clone();
                if let Some(anchor_rect) = self.anchor_rect_for_diagnostic(&diag) {
                    self.open_proof_hover_now(diag_idx, anchor_rect, true, true, cx);
                }
            }
        } else if was_alt && !is_alt {
            // Bare second Option (Alt) tap while popover is open dismisses it cleanly.
            if self.alt_pressed_while_popover_open && !self.alt_hover_used_key {
                self.dismiss_proof_hover(cx);
            }
            self.alt_pressed_while_popover_open = false;
            self.alt_hover_used_key = false;
        }
    }

    fn update_proof_hover_on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let hover_enabled = {
            let p = &cx.global::<AppConfigGlobal>().0.proofing;
            p.enabled && p.inline_underlines && p.hover_popover
        };
        if !hover_enabled {
            self.hovered_proof_target = None;
            if self
                .proof_hover_popover
                .as_ref()
                .is_some_and(|p| !p.opened_by_cursor)
            {
                self.dismiss_proof_hover(cx);
            }
            return;
        }

        // Keep an active cursor-opened popover or a popover currently under the pointer intact.
        if self
            .proof_hover_popover
            .as_ref()
            .is_some_and(|p| p.pointer_in_popover || p.opened_by_cursor)
        {
            return;
        }

        let hit = self.hit_test_proof_at_point(event.position, window, cx);
        match hit {
            Some((diag_idx, anchor_rect)) => {
                let diag_range = self.proof_report.diagnostics[diag_idx].byte_range.clone();
                let target_changed = self
                    .hovered_proof_target
                    .as_ref()
                    .is_none_or(|(r, _)| *r != diag_range);
                self.hovered_proof_target = Some((diag_range.clone(), anchor_rect));

                // Already showing this diagnostic: cancel any pending hide timer.
                if let Some(popover) = &self.proof_hover_popover
                    && popover.diagnostic.byte_range == diag_range
                {
                    self.proof_hover_hide_task = None;
                    return;
                }

                // Auto hover popover: schedule Zed-style hover delay.
                if target_changed {
                    self.schedule_proof_hover_show(diag_range, anchor_rect, cx);
                }
            }
            None => {
                self.hovered_proof_target = None;
                self.proof_hover_show_task = None;
                if self.proof_hover_popover.is_some() {
                    self.schedule_proof_hover_hide(cx);
                }
            }
        }
    }

    fn ignore_proof_once(&mut self, key: IgnoreKey, cx: &mut Context<Self>) {
        self.proof_ignored.insert(key);
        if let Ok((vault, _rel, doc_key)) = self.ensure_doc_vault_and_key(cx) {
            let _ = save_proof_ignores(&vault, &doc_key, &self.proof_ignored);
        }
        self.proof_report.retain_not_ignored(&self.proof_ignored);
        let updated = self.proof_report.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_proof_report(updated, cx);
        });
        cx.notify();
    }

    fn unignore_proof(&mut self, key: IgnoreKey, cx: &mut Context<Self>) {
        if !self.proof_ignored.remove(&key) {
            return;
        }
        if let Ok((vault, _rel, doc_key)) = self.ensure_doc_vault_and_key(cx) {
            let _ = save_proof_ignores(&vault, &doc_key, &self.proof_ignored);
        }
        self.proof_report.unignore(&key);
        let updated = self.proof_report.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_proof_report(updated, cx);
        });
        cx.notify();
    }

    fn reset_proof_ignores(&mut self, cx: &mut Context<Self>) -> StatusMessage {
        let cleared_keys = self.proof_ignored.len();
        let restored_diags = self.proof_report.ignored_diagnostics.len();
        if cleared_keys == 0 && restored_diags == 0 {
            return StatusMessage::info("No ignored Proof suggestions in this document");
        }
        self.proof_ignored.clear();
        if let Ok((vault, _rel, doc_key)) = self.ensure_doc_vault_and_key(cx) {
            let _ = save_proof_ignores(&vault, &doc_key, &self.proof_ignored);
        }
        self.proof_report.restore_all_ignored();
        let updated = self.proof_report.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_proof_report(updated, cx);
        });
        // Re-run Harper immediately so any ignores that weren't in the cached report
        // (e.g. while proofing was paused or mid-edit) are freshly evaluated.
        self.schedule_proof(true, cx);
        cx.notify();
        let count = restored_diags.max(cleared_keys);
        let noun = if count == 1 {
            "suggestion"
        } else {
            "suggestions"
        };
        StatusMessage::info(format!("Restored {count} ignored Proof {noun}"))
    }

    fn add_word_to_dictionary(&mut self, word: String, cx: &mut Context<Self>) -> StatusMessage {
        let trimmed = word.trim().to_string();
        if trimmed.is_empty() {
            return StatusMessage::error("No word to add to dictionary");
        }

        // Prefer vault-local dictionary when working inside an active vault; fall back to global.
        let active_vault = cx.global::<AppVaultStore>().0.read(cx).vault();
        let use_vault_dict = active_vault.as_ref().is_some_and(|v| {
            self.buffer
                .path()
                .is_none_or(|p| v.rel_path_of(p).is_some())
        });

        let (dict_path, scope_label) = if use_vault_dict && let Some(vault) = active_vault {
            (vault.dictionary_path(), "vault dictionary")
        } else {
            (
                cx.global::<AppPathsGlobal>().0.global_dictionary_file(),
                "global dictionary",
            )
        };

        match append_dictionary_word(&dict_path, &trimmed) {
            Ok(added) => {
                // Immediately drop matching spelling diagnostics and trigger a fresh Harper pass.
                self.proof_report.diagnostics.retain(|d| {
                    !(d.can_add_to_dictionary && d.offending_text.eq_ignore_ascii_case(&trimmed))
                });
                let updated = self.proof_report.clone();
                self.tools_pane.update(cx, |pane, cx| {
                    pane.set_proof_report(updated, cx);
                });
                self.schedule_proof(true, cx);

                if added {
                    StatusMessage::info(format!("Added '{trimmed}' to {scope_label}"))
                } else {
                    StatusMessage::info(format!("'{trimmed}' is already in {scope_label}"))
                }
            }
            Err(err) => StatusMessage::error(format!("Dictionary update failed: {err}")),
        }
    }

    fn toggle_proof_enabled(&mut self, cx: &mut Context<Self>) {
        let enabled = {
            let cfg = &mut cx.global_mut::<AppConfigGlobal>().0.proofing;
            cfg.enabled = !cfg.enabled;
            cfg.enabled
        };
        let cfg_snapshot = cx.global::<AppConfigGlobal>().0.clone();
        let _ = cx.global::<AppPathsGlobal>().0.save_config(&cfg_snapshot);
        self.schedule_proof(true, cx);
        let msg = if enabled {
            "Harper proofing enabled"
        } else {
            "Harper proofing disabled"
        };
        self.show_transient_notice(TransientNotice::Status(StatusMessage::info(msg)), cx);
    }

    fn toggle_inline_underlines(&mut self, cx: &mut Context<Self>) {
        let enabled = {
            let cfg = &mut cx.global_mut::<AppConfigGlobal>().0.proofing;
            cfg.inline_underlines = !cfg.inline_underlines;
            cfg.inline_underlines
        };
        let cfg_snapshot = cx.global::<AppConfigGlobal>().0.clone();
        let _ = cx.global::<AppPathsGlobal>().0.save_config(&cfg_snapshot);
        if enabled && self.proof_stale {
            self.schedule_proof(true, cx);
        }
        let msg = if enabled {
            "Inline proofing underlines enabled"
        } else {
            "Inline proofing underlines hidden"
        };
        self.show_transient_notice(TransientNotice::Status(StatusMessage::info(msg)), cx);
    }

    fn navigate_proof_diagnostic(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TransientNotice {
        if !cx.global::<AppConfigGlobal>().0.proofing.enabled {
            return TransientNotice::Status(StatusMessage::info(
                "Proofing is disabled (open :proof to enable)",
            ));
        }
        if self.proof_stale {
            self.schedule_proof(true, cx);
            return TransientNotice::Status(StatusMessage::info("Running Harper proofing…"));
        }
        let cursor = self.buffer.cursor();
        let target_idx = if forward {
            self.proof_report.next_diagnostic_index(cursor)
        } else {
            self.proof_report.prev_diagnostic_index(cursor)
        };

        let Some(idx) = target_idx else {
            return TransientNotice::Status(StatusMessage::info("No proofing issues"));
        };
        let total = self.proof_report.len();
        let diag = self.proof_report.diagnostics[idx].clone();
        self.jump_to_span(diag.byte_range.clone(), true, true, window, cx);
        self.tools_pane.update(cx, |pane, cx| {
            pane.sync_selected_diagnostic_index(idx, cx);
        });
        TransientNotice::Status(StatusMessage::info(format!(
            "[{}/{}] {}: {}",
            idx + 1,
            total,
            diag.severity.label(),
            diag.message
        )))
    }

    fn open_proof_quick_fix(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TransientNotice> {
        if !cx.global::<AppConfigGlobal>().0.proofing.enabled {
            return Some(TransientNotice::Status(StatusMessage::info(
                "Proofing is disabled (open :proof to enable)",
            )));
        }
        if self.proof_stale {
            self.schedule_proof(true, cx);
            return Some(TransientNotice::Status(StatusMessage::info(
                "Running Harper proofing…",
            )));
        }
        let cursor = self.buffer.cursor();
        let Some(idx) = self.proof_report.diagnostic_at_cursor(cursor) else {
            return Some(TransientNotice::Status(StatusMessage::info(
                "No proofing issue under cursor",
            )));
        };
        let diag = self.proof_report.diagnostics[idx].clone();
        self.selected_proof_highlight = Some(diag.byte_range.clone());
        self.tools_pane.update(cx, |pane, cx| {
            pane.sync_selected_diagnostic_index(idx, cx);
        });

        self.quick_switcher = None;
        self.dismiss_proof_hover(cx);
        let modal = cx.new(|cx| ProofQuickFixModal::new(diag, window, cx));
        cx.subscribe_in(
            &modal,
            window,
            |this, _modal, event, window, cx| match event {
                ProofQuickFixEvent::ApplySuggestion {
                    byte_range,
                    suggestion,
                } => {
                    this.apply_proof_suggestion(
                        byte_range.clone(),
                        suggestion.clone(),
                        true,
                        window,
                        cx,
                    );
                }
                ProofQuickFixEvent::IgnoreOnce(key) => {
                    this.close_proof_quick_fix(window, cx);
                    this.ignore_proof_once(key.clone(), cx);
                    this.show_transient_notice(
                        TransientNotice::Status(StatusMessage::info("Ignored once")),
                        cx,
                    );
                }
                ProofQuickFixEvent::AddToDictionary(word) => {
                    this.close_proof_quick_fix(window, cx);
                    let msg = this.add_word_to_dictionary(word.clone(), cx);
                    this.show_transient_notice(TransientNotice::Status(msg), cx);
                }
                ProofQuickFixEvent::Dismiss => {
                    this.close_proof_quick_fix(window, cx);
                }
            },
        )
        .detach();
        self.proof_quick_fix = Some(modal);
        cx.notify();
        None
    }

    fn close_proof_quick_fix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.proof_quick_fix = None;
        if !self.right_pane.is_visible() {
            self.selected_proof_highlight = None;
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    /// Open a Markdown file inside this window, flushing any dirty edits to the previous file first.
    pub fn open_file_in_current_window(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .buffer
            .path()
            .is_some_and(|cur| Self::same_path(cur, &path))
        {
            self.refresh_doc_archives_from_disk(cx);
            if self.left_pane.pointer_inside() && self.can_focus_pane_on_hover(cx) {
                self.focus_pane(PaneSide::Left, window, cx);
            } else {
                self.focus_handle.focus(window);
            }
            cx.notify();
            return;
        }

        self.flush_save();
        match TextBuffer::open_file(&path) {
            Ok(new_buf) => {
                self.buffer = new_buf;
                let _ = self.vim.enter_normal_mode(&mut self.buffer);
                self.markdown_cache.invalidate();
                self.markdown_cache.sync(&self.buffer);
                self.layout_cache.reset_for_document();
                self.scroll_y = 0.0;
                self.needs_typewriter_align = true;
                self.desired_x = None;
                self.marked_range = None;
                self.external_conflict = None;
                self.proof_ignored.clear();
                self.proof_quick_fix = None;
                self.dismiss_proof_hover(cx);
                self.hovered_proof_target = None;
                self.selected_proof_highlight = None;
                self.proof_report = ProofReport::empty(self.buffer.revision());
                self.load_doc_comments_and_archives(cx);
                self.schedule_proof(true, cx);
                self.schedule_stats(true, cx);

                let vault_store = cx.global::<AppVaultStore>().0.clone();
                vault_store.update(cx, |s, cx| s.record_opened_path(&path, cx));

                self.library_pane.update(cx, |pane, cx| {
                    pane.set_active_file_path(Some(path.clone()), cx);
                });

                cx.global_mut::<AppStateGlobal>().0.last_open_file = Some(path);
                let state = cx.global::<AppStateGlobal>().0.clone();
                let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);

                if self.left_pane.pointer_inside() && self.can_focus_pane_on_hover(cx) {
                    self.focus_pane(PaneSide::Left, window, cx);
                } else {
                    self.focus_handle.focus(window);
                }
                cx.notify();
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!(
                        "Failed to open file: {err}"
                    ))),
                    cx,
                );
            }
        }
    }

    /// Open or dismiss the sharp-cornered Quick-Switcher fuzzy modal (`Cmd+P` / `:find`).
    pub fn toggle_quick_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_switcher.is_some() {
            self.close_quick_switcher(window, cx);
            return;
        }
        self.proof_quick_fix = None;
        self.dismiss_proof_hover(cx);
        self.settings_modal = None;
        let modal = cx.new(|cx| QuickSwitcherModal::new(window, cx));
        cx.subscribe_in(
            &modal,
            window,
            |this, _modal, event, window, cx| match event {
                QuickSwitcherEvent::OpenNote { path, new_window } => {
                    this.close_quick_switcher(window, cx);
                    if *new_window {
                        let path = path.clone();
                        gpui::App::defer(cx, move |cx| {
                            crate::open_path_in_new_window(path, cx);
                        });
                    } else {
                        this.open_file_in_current_window(path.clone(), window, cx);
                    }
                }
                QuickSwitcherEvent::Dismiss => {
                    this.close_quick_switcher(window, cx);
                }
            },
        )
        .detach();
        self.quick_switcher = Some(modal);
        cx.notify();
    }

    fn close_quick_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_switcher = None;
        self.focus_handle.focus(window);
        cx.notify();
    }

    /// Toggle the unified Settings view (`Cmd+,` or macOS menubar Settings…).
    pub fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_modal.is_some() {
            self.close_settings(window, cx);
        } else {
            self.open_settings(SettingsTab::General, window, cx);
        }
    }

    /// Open the unified Settings view directly on `initial_tab` (or switch tab if already open).
    pub fn open_settings(
        &mut self,
        initial_tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = &self.settings_modal {
            existing.update(cx, |m, cx| m.set_tab(initial_tab, cx));
            let handle = existing.read(cx).focus_handle(cx);
            handle.focus(window);
            cx.notify();
            return;
        }
        self.quick_switcher = None;
        self.proof_quick_fix = None;
        self.dismiss_proof_hover(cx);
        let modal = cx.new(|cx| SettingsModal::new(initial_tab, window, cx));
        cx.subscribe_in(
            &modal,
            window,
            |this, _modal, event, window, cx| match event {
                SettingsEvent::Dismiss => {
                    this.close_settings(window, cx);
                }
                SettingsEvent::SyncAllWindows {
                    reproof,
                    restats,
                    realign_typewriter,
                } => {
                    this.apply_settings_sync(*reproof, *restats, *realign_typewriter, cx);
                    crate::sync_other_editor_windows(
                        window.window_handle(),
                        *reproof,
                        *restats,
                        *realign_typewriter,
                        cx,
                    );
                }
            },
        )
        .detach();
        self.settings_modal = Some(modal);
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_modal = None;
        self.focus_handle.focus(window);
        cx.notify();
    }

    /// Apply updated global config/theme/dictionary state to this `EditorView` live.
    pub fn apply_settings_sync(
        &mut self,
        reproof: bool,
        restats: bool,
        realign_typewriter: bool,
        cx: &mut Context<Self>,
    ) {
        {
            let e = &cx.global::<AppConfigGlobal>().0.editor;
            self.vim.config.visual_line_motions = e.visual_line_motions;
            self.vim.config.checklist_toggle_key = e.checklist_toggle_char();
        }
        if realign_typewriter {
            self.needs_typewriter_align = true;
        }
        if reproof {
            self.schedule_proof(true, cx);
        }
        if restats {
            self.schedule_stats(true, cx);
        }
        cx.notify();
    }

    fn any_modal_open(&self) -> bool {
        self.settings_modal.is_some()
            || self.quick_switcher.is_some()
            || self.proof_quick_fix.is_some()
    }

    fn any_pane_has_text_input(&self, cx: &Context<Self>) -> bool {
        (self.left_pane.is_visible() && self.library_pane.read(cx).has_active_text_input())
            || (self.right_pane.is_visible() && self.tools_pane.read(cx).has_active_text_input())
    }

    /// Returns `true` when Vim is actively in a non-Normal mode or mid-sequence and must own keyboard input.
    fn vim_owns_keyboard(&self) -> bool {
        self.vim.mode() != VimMode::Normal || self.vim.has_pending_input()
    }

    fn can_focus_pane_on_hover(&self, cx: &Context<Self>) -> bool {
        !self.any_modal_open()
            && !self.vim_owns_keyboard()
            && !self.any_pane_has_text_input(cx)
            && !self
                .proof_hover_popover
                .as_ref()
                .is_some_and(|p| p.keyboard_armed)
    }

    fn focus_pane(&self, side: PaneSide, window: &mut Window, cx: &mut Context<Self>) {
        match side {
            PaneSide::Left => {
                let handle = self.library_pane.read(cx).focus_handle();
                handle.focus(window);
                self.library_pane.update(cx, |_, cx| cx.notify());
            }
            PaneSide::Right => {
                let handle = self.tools_pane.read(cx).focus_handle();
                handle.focus(window);
                self.tools_pane.update(cx, |_, cx| cx.notify());
            }
        }
    }

    fn pane_pointer_inside(&self, side: PaneSide) -> bool {
        match side {
            PaneSide::Left => self.left_pane.pointer_inside(),
            PaneSide::Right => self.right_pane.pointer_inside(),
        }
    }

    fn sync_hovered_pane_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_focus_pane_on_hover(cx) {
            return;
        }
        for side in [PaneSide::Left, PaneSide::Right] {
            if self.pane_pointer_inside(side) && !self.is_pane_focused(side, window, cx) {
                self.focus_pane(side, window, cx);
                break;
            }
        }
    }

    fn is_pane_focused(&self, side: PaneSide, window: &Window, cx: &Context<Self>) -> bool {
        match side {
            PaneSide::Left => self.library_pane.read(cx).focus_handle().is_focused(window),
            PaneSide::Right => self.tools_pane.read(cx).focus_handle().is_focused(window),
        }
    }

    fn clear_pane_pending_keys(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        match side {
            PaneSide::Left => self.library_pane.update(cx, |p, _| p.clear_pending_keys()),
            PaneSide::Right => self.tools_pane.update(cx, |p, _| p.clear_pending_keys()),
        }
    }

    fn apply_pane_event(
        &mut self,
        side: PaneSide,
        event: PaneEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_visible = match side {
            PaneSide::Left => self.left_pane.is_visible(),
            PaneSide::Right => self.right_pane.is_visible(),
        };
        let was_right_visible = self.right_pane.is_visible();
        let effect = match side {
            PaneSide::Left => self.left_pane.apply(event),
            PaneSide::Right => self.right_pane.apply(event),
        };
        self.handle_pane_effect(side, effect, window, cx);
        if side == PaneSide::Left && !self.left_pane.is_visible() {
            self.library_pane
                .update(cx, |pane, cx| pane.dismiss_context_menu(cx));
        }

        let (pane_visible, pane_locked) = match side {
            PaneSide::Left => (self.left_pane.is_visible(), self.left_pane.interaction_lock),
            PaneSide::Right => (
                self.right_pane.is_visible(),
                self.right_pane.interaction_lock,
            ),
        };
        match event {
            PaneEvent::PointerEnteredHotZone | PaneEvent::PointerEnteredPane => {
                if pane_visible && self.can_focus_pane_on_hover(cx) {
                    self.focus_pane(side, window, cx);
                    if !was_visible {
                        let weak = cx.entity().downgrade();
                        window.on_next_frame(move |window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                if this.pane_pointer_inside(side)
                                    && this.can_focus_pane_on_hover(cx)
                                    && !this.is_pane_focused(side, window, cx)
                                {
                                    this.focus_pane(side, window, cx);
                                }
                            });
                        });
                    }
                }
            }
            PaneEvent::PointerLeftPane => {
                self.clear_pane_pending_keys(side, cx);
                if !pane_locked && self.is_pane_focused(side, window, cx) && !self.any_modal_open()
                {
                    self.focus_handle.focus(window);
                }
            }
            _ => {}
        }

        if side == PaneSide::Right && !was_right_visible && self.right_pane.is_visible() {
            match self.tools_pane.read(cx).active_tab() {
                RightTab::Archive | RightTab::Comments => {
                    self.refresh_doc_archives_from_disk(cx);
                }
                RightTab::Stats => {
                    if self.stats_dirty {
                        self.schedule_stats(true, cx);
                    }
                }
                RightTab::Proof => {
                    if self.proof_stale {
                        self.schedule_proof(true, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    fn handle_pane_effect(
        &mut self,
        side: PaneSide,
        effect: PaneEffect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task_slot = match side {
            PaneSide::Left => &mut self.left_hide_task,
            PaneSide::Right => &mut self.right_hide_task,
        };
        match effect {
            PaneEffect::None => {}
            PaneEffect::CancelHide => {
                *task_slot = None;
            }
            PaneEffect::ScheduleHide => {
                *task_slot = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(PANE_HIDE_DEBOUNCE_MS))
                        .await;
                    let _ = this.update_in(cx, |view, window, cx| {
                        let is_hidden = match side {
                            PaneSide::Left => {
                                view.left_hide_task = None;
                                view.left_pane.apply(PaneEvent::HideTimerElapsed);
                                !view.left_pane.is_visible()
                            }
                            PaneSide::Right => {
                                view.right_hide_task = None;
                                view.right_pane.apply(PaneEvent::HideTimerElapsed);
                                !view.right_pane.is_visible()
                            }
                        };
                        if is_hidden {
                            if side == PaneSide::Left {
                                view.library_pane
                                    .update(cx, |pane, cx| pane.dismiss_context_menu(cx));
                            }
                            view.clear_pane_pending_keys(side, cx);
                            if view.is_pane_focused(side, window, cx) && !view.any_modal_open() {
                                view.focus_handle.focus(window);
                            }
                        }
                        cx.notify();
                    });
                }));
            }
        }
    }

    fn toggle_right_tab(&mut self, tab: RightTab, window: &mut Window, cx: &mut Context<Self>) {
        let current_tab = self.tools_pane.read(cx).active_tab();
        if self.right_pane.is_visible() && current_tab == tab {
            self.apply_pane_event(PaneSide::Right, PaneEvent::ToggleByCommand, window, cx);
            self.focus_handle.focus(window);
        } else {
            self.tools_pane
                .update(cx, |t, cx| t.set_active_tab(tab, cx));
            self.apply_pane_event(PaneSide::Right, PaneEvent::OpenByCommand, window, cx);
            let handle = self.tools_pane.read(cx).focus_handle();
            handle.focus(window);
        }
    }

    fn reload_active_file_from_disk(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        self.buffer.reload_from_disk().map_err(|e| e.to_string())?;
        let _ = self.vim.enter_normal_mode(&mut self.buffer);
        self.markdown_cache.sync(&self.buffer);
        self.layout_cache.reset_for_document();
        self.external_conflict = None;
        self.needs_typewriter_align = true;
        self.proof_quick_fix = None;
        self.selected_proof_highlight = None;
        self.comments.reanchor_all(&self.buffer);
        self.active_doc_vault = self.resolve_doc_vault_and_rel(cx);
        if let Some((vault, rel)) = &self.active_doc_vault {
            let doc_key = vault.doc_key_for_path(rel).ok().flatten();
            self.active_doc_key = doc_key.clone();
            if let Some(key) = doc_key {
                self.archive_index = load_archive_index(vault, &key).unwrap_or_default();
                self.proof_ignored = load_proof_ignores(vault, &key).unwrap_or_default();
            } else {
                self.archive_index = ArchiveIndex::default();
                self.proof_ignored.clear();
            }
        } else {
            self.active_doc_key = None;
            self.archive_index = ArchiveIndex::default();
            self.proof_ignored.clear();
        }
        let comments_snap = self.comments.clone();
        let archive_snap = self.archive_index.clone();
        self.tools_pane.update(cx, |pane, cx| {
            pane.set_comments(comments_snap, None, cx);
            pane.set_archive_index(archive_snap, cx);
        });
        self.schedule_proof(true, cx);
        self.schedule_stats(true, cx);
        cx.notify();
        Ok(())
    }

    fn handle_external_file_modified(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(open_path) = self.buffer.path().map(Path::to_path_buf) else {
            return;
        };
        if !Self::same_path(&open_path, path) {
            return;
        }

        // Ignore delayed FSEvents from our own saves, metadata-only OS touches, and
        // external writes whose content already matches our buffer.
        let Ok(disk_text) = std::fs::read_to_string(&open_path) else {
            return;
        };
        match self.buffer.classify_external_disk_content(&disk_text) {
            ExternalDiskChange::NoChange => {
                self.buffer.record_disk_sync(&disk_text);
            }
            ExternalDiskChange::ReloadClean => {
                if self.reload_active_file_from_disk(cx).is_ok() {
                    self.show_transient_notice(
                        TransientNotice::Status(StatusMessage::info("Reloaded from disk")),
                        cx,
                    );
                }
            }
            ExternalDiskChange::Conflict => {
                self.external_conflict = Some(open_path);
                cx.notify();
            }
        }
    }

    fn handle_external_file_removed(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(open_path) = self.buffer.path() else {
            return;
        };
        if Self::same_path(open_path, path) {
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::error(
                    "File removed on disk (use :w to re-save)",
                )),
                cx,
            );
        }
    }

    fn handle_entry_moved(&mut self, old_path: &Path, new_path: &Path, cx: &mut Context<Self>) {
        let Some(open_path) = self.buffer.path().map(Path::to_path_buf) else {
            return;
        };
        let updated = if Self::same_path(&open_path, old_path) {
            Some(new_path.to_path_buf())
        } else if let Ok(rel_suffix) = open_path.strip_prefix(old_path) {
            Some(new_path.join(rel_suffix))
        } else {
            None
        };

        if let Some(target) = updated {
            self.buffer.set_path(Some(target.clone()));
            self.refresh_doc_archives_from_disk(cx);
            self.layout_cache.invalidate_image_previews();
            self.library_pane.update(cx, |pane, cx| {
                pane.set_active_file_path(Some(target.clone()), cx);
            });
            cx.global_mut::<AppStateGlobal>().0.last_open_file = Some(target);
            let state = cx.global::<AppStateGlobal>().0.clone();
            let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);
            cx.notify();
        } else {
            // An image or sibling asset may have moved; refresh any inline previews.
            if self.layout_cache.invalidate_image_previews() {
                cx.notify();
            }
        }
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        if a == b {
            return true;
        }
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(ca), Ok(cb)) => ca == cb,
            _ => false,
        }
    }

    /// Flush any dirty edits immediately to disk (no-op if buffer has no path or is clean).
    pub fn flush_save(&mut self) {
        self.autosave_task = None;
        if self.buffer.path().is_some() && self.buffer.is_dirty() {
            let _ = self.buffer.save();
        }
        self.persist_comments_if_dirty();
    }

    /// Display a brief transient notice in the bottom overlay and schedule a single-shot
    /// auto-hide timer (cancelling any previous timer; zero idle polling).
    pub fn show_transient_notice(&mut self, notice: TransientNotice, cx: &mut Context<Self>) {
        let hide_ms = cx.global::<AppConfigGlobal>().0.editor.mode_overlay_hide_ms;
        self.transient_notice = Some(notice);
        if hide_ms == 0 {
            self.notice_hide_task = None;
            cx.notify();
            return;
        }
        self.notice_hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(hide_ms))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.transient_notice = None;
                view.notice_hide_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Schedule a single-shot debounced auto-save for the current revision.
    /// Dropping any previous `autosave_task` cancels stale timers (zero idle polling).
    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        if self.buffer.path().is_none() || !self.buffer.is_dirty() {
            return;
        }
        let target_revision = self.buffer.revision();
        let delay_ms = cx
            .global::<AppConfigGlobal>()
            .0
            .editor
            .auto_save_debounce_ms;
        self.autosave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = this.update(cx, |view, _cx| {
                if view.external_conflict.is_none()
                    && view.buffer.revision() == target_revision
                    && view.buffer.is_dirty()
                {
                    let _ = view.buffer.save();
                }
                view.persist_comments_if_dirty();
            });
        }));
    }

    fn after_edit(&mut self, cx: &mut Context<Self>) {
        self.desired_x = None;
        self.needs_typewriter_align = true;
        self.dismiss_proof_hover(cx);
        self.hovered_proof_target = None;
        self.sync_comments_with_buffer(cx);
        self.schedule_autosave(cx);
        self.schedule_proof(false, cx);
        self.schedule_stats(false, cx);
        cx.notify();
    }

    fn current_visual_reveal_range(&self) -> Option<Range<usize>> {
        match self.vim.visual_selection_paint(&self.buffer) {
            ccw_core::vim::VisualSelectionPaint::None => None,
            ccw_core::vim::VisualSelectionPaint::Range(r) => (!r.is_empty()).then_some(r),
            ccw_core::vim::VisualSelectionPaint::Block(lines) => {
                let mut lo = usize::MAX;
                let mut hi = 0usize;
                for (_, r) in lines {
                    if !r.is_empty() {
                        lo = lo.min(r.start);
                        hi = hi.max(r.end);
                    }
                }
                (lo < hi).then_some(lo..hi)
            }
        }
    }

    fn window_point_to_click(
        &mut self,
        pos: Point<Pixels>,
        cmd_down: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> CanvasClickAction {
        self.markdown_cache.sync(&self.buffer);
        let (focus_mode, render_markdown) = {
            let e = &cx.global::<AppConfigGlobal>().0.editor;
            (e.focus_dimming, e.render_markdown)
        };
        let visual_range = self.current_visual_reveal_range();
        let markdown = self.markdown_cache.document();
        let focus_range = active_focus_range(&self.buffer, markdown, focus_mode);
        let active_reveal =
            render_markdown.then(|| ActiveReveal::compute(&self.buffer, markdown, visual_range));
        let proof_diagnostics = Self::active_proof_slice(&self.proof_report, cx);
        let layout_ctx = LayoutContext {
            buffer: &self.buffer,
            markdown,
            focus_range: focus_range.as_ref(),
            proof_diagnostics,
            render_markdown,
            active_reveal: active_reveal.as_ref(),
        };
        let local_x = f32::from(pos.x) - self.last_prose_origin_x;
        let doc_y = f32::from(pos.y) - f32::from(self.last_bounds.origin.y) - self.last_top_padding
            + self.scroll_y;
        self.layout_cache
            .hit_test_click(local_x, doc_y, cmd_down, layout_ctx, window)
    }

    fn window_point_to_byte(
        &mut self,
        pos: Point<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> usize {
        match self.window_point_to_click(pos, false, window, cx) {
            CanvasClickAction::MoveCursor { byte_offset } => byte_offset,
            CanvasClickAction::ToggleCheckbox { doc_check_byte } => doc_check_byte,
            CanvasClickAction::OpenLink { .. }
            | CanvasClickAction::OpenLocalFile { .. }
            | CanvasClickAction::OpenWikiLink { .. }
            | CanvasClickAction::JumpToFootnote { .. } => self.buffer.cursor(),
        }
    }

    fn toggle_task_checkbox_at(&mut self, doc_check_byte: usize, cx: &mut Context<Self>) {
        if doc_check_byte + 1 > self.buffer.len_bytes() {
            return;
        }
        let current = self.buffer.slice_bytes(doc_check_byte..doc_check_byte + 1);
        let replacement = match current.as_str() {
            " " => "x",
            "x" | "X" => " ",
            _ => return,
        };
        let saved_sel = self.buffer.selection();
        self.buffer.begin_edit_group();
        self.buffer
            .replace_range(doc_check_byte..doc_check_byte + 1, replacement);
        self.buffer.set_selection(saved_sel);
        self.buffer.end_edit_group();
        self.sync_comments_with_buffer(cx);
        self.schedule_autosave(cx);
        self.schedule_proof(false, cx);
        self.schedule_stats(false, cx);
        cx.notify();
    }

    fn open_wikilink_target(&mut self, target: &str, window: &mut Window, cx: &mut Context<Self>) {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return;
        }
        // Strip optional `#heading` anchor suffix when resolving file path.
        let note_part = trimmed.split('#').next().unwrap_or(trimmed).trim();
        if note_part.is_empty() {
            return;
        }
        let target_lower = note_part.to_ascii_lowercase();
        let target_with_md = if target_lower.ends_with(".md") {
            target_lower.clone()
        } else {
            format!("{target_lower}.md")
        };

        let store = cx.global::<AppVaultStore>().0.clone();
        let resolved: Option<PathBuf> = store.read(cx).tree().all_notes.iter().find_map(|entry| {
            let rel_lower = entry.rel_path.to_ascii_lowercase();
            let name_lower = entry.display_name.to_ascii_lowercase();
            if rel_lower == target_with_md
                || rel_lower == target_lower
                || name_lower == target_lower
                || name_lower == target_with_md
            {
                Some(entry.abs_path.clone())
            } else {
                None
            }
        });

        if let Some(path) = resolved {
            self.open_file_in_current_window(path, window, cx);
        } else {
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::error(format!(
                    "WikiLink not found in vault: {note_part}"
                ))),
                cx,
            );
        }
    }

    fn jump_to_footnote(&mut self, label: &str, cx: &mut Context<Self>) {
        self.markdown_cache.sync(&self.buffer);
        if let Some(def) = self.markdown_cache.document().footnote_def(label) {
            let target_offset = def.byte_offset.min(self.buffer.len_bytes());
            self.buffer.set_cursor(target_offset);
            self.needs_typewriter_align = true;
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::info(format!(
                    "Jumped to footnote [^{label}]"
                ))),
                cx,
            );
            cx.notify();
        } else {
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::error(format!(
                    "Footnote definition [^{label}]: not found"
                ))),
                cx,
            );
        }
    }

    fn open_external_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if !is_safe_open_url(url) {
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::error("Unsupported link URL scheme")),
                cx,
            );
            return;
        }
        match std::process::Command::new("open").arg(url.trim()).spawn() {
            Ok(_) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::info(format!("Opened {}", url.trim()))),
                    cx,
                );
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!(
                        "Failed to open link: {err}"
                    ))),
                    cx,
                );
            }
        }
    }

    /// Open a local image file (Cmd+Click on an image card) in the system default app.
    ///
    /// The path comes from Markdown text, so only files with an image extension are opened.
    /// Anything else (scripts, `.command` files, documents) is only revealed in Finder, so a
    /// note can never make Cmd+Click launch a program.
    fn open_local_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let is_image = is_image_file_name(&name);
        let mut command = std::process::Command::new("open");
        if !is_image {
            command.arg("-R");
        }
        match command.arg(path).spawn() {
            Ok(_) => {
                let message = if is_image {
                    format!("Opened {name}")
                } else {
                    format!("{name} is not an image; revealed it in Finder")
                };
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::info(message)),
                    cx,
                );
            }
            Err(err) => {
                self.show_transient_notice(
                    TransientNotice::Status(StatusMessage::error(format!(
                        "Failed to open file: {err}"
                    ))),
                    cx,
                );
            }
        }
    }

    pub fn notify_render_markdown_changed(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.needs_typewriter_align = true;
        let label = if enabled {
            "Rendered Markdown: On"
        } else {
            "Rendered Markdown: Off"
        };
        self.show_transient_notice(TransientNotice::Status(StatusMessage::info(label)), cx);
    }

    fn dispatch_vim_key(&mut self, input: KeyInput, window: &mut Window, cx: &mut Context<Self>) {
        // Keep Vim runtime config in sync with AppConfigGlobal.
        let (
            visual_motions,
            checklist_toggle_key,
            sync_system_clipboard,
            focus_mode,
            render_markdown,
        ) = {
            let e = &cx.global::<AppConfigGlobal>().0.editor;
            (
                e.visual_line_motions,
                e.checklist_toggle_char(),
                e.sync_system_clipboard,
                e.focus_dimming,
                e.render_markdown,
            )
        };
        self.vim.config.visual_line_motions = visual_motions;
        self.vim.config.checklist_toggle_key = checklist_toggle_key;
        self.vim.config.sync_system_clipboard = sync_system_clipboard;

        self.markdown_cache.sync(&self.buffer);
        let visual_range = self.current_visual_reveal_range();
        let markdown = self.markdown_cache.document();
        let focus_range = active_focus_range(&self.buffer, markdown, focus_mode);
        let active_reveal =
            render_markdown.then(|| ActiveReveal::compute(&self.buffer, markdown, visual_range));

        let visible_doc_top = (self.scroll_y - self.last_top_padding).max(0.0);
        let visible_doc_bottom =
            (self.scroll_y - self.last_top_padding + self.viewport_height).max(0.0);

        let clipboard_text = cx.read_from_clipboard().and_then(|item| item.text());
        let proof_cfg = &cx.global::<AppConfigGlobal>().0.proofing;
        let proof_diagnostics: &[ProofDiagnostic] =
            if proof_cfg.enabled && proof_cfg.inline_underlines {
                &self.proof_report.diagnostics
            } else {
                &[]
            };

        let effects = {
            let mut layout_adapter = GpuiMotionLayout {
                cache: &mut self.layout_cache,
                markdown,
                focus_range,
                proof_diagnostics,
                render_markdown,
                active_reveal,
                visible_doc_top,
                visible_doc_bottom,
                viewport_height: self.viewport_height,
                window,
            };
            self.vim.handle_key(
                input,
                &mut self.buffer,
                &mut layout_adapter,
                clipboard_text.as_deref(),
            )
        };

        self.process_vim_effects(effects, window, cx);
        if self.vim_owns_keyboard()
            && !self.focus_handle.is_focused(window)
            && !self.any_modal_open()
        {
            self.focus_handle.focus(window);
        }
    }

    fn process_vim_effects(
        &mut self,
        effects: Vec<VimEffect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.process_vim_effects_inner(effects, true, window, cx);
    }

    fn process_vim_effects_without_scroll_align(
        &mut self,
        effects: Vec<VimEffect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.process_vim_effects_inner(effects, false, window, cx);
    }

    fn process_vim_effects_inner(
        &mut self,
        effects: Vec<VimEffect>,
        align_scroll: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut buffer_changed = false;
        let mut explicit_scroll = false;
        let mut pending_notice: Option<TransientNotice> = None;

        for effect in effects {
            match effect {
                VimEffect::BufferChanged => {
                    buffer_changed = true;
                }
                VimEffect::ModeChanged(mode) => {
                    if mode != VimMode::Normal && !self.any_modal_open() {
                        self.focus_handle.focus(window);
                    } else if mode == VimMode::Normal {
                        self.sync_hovered_pane_focus(window, cx);
                    }
                    if mode == VimMode::CommandLine {
                        let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
                        let themes = Theme::list_available(&themes_dir);
                        let vaults = cx
                            .global::<AppConfigGlobal>()
                            .0
                            .vaults
                            .iter()
                            .map(|v| v.name.clone())
                            .collect();
                        self.vim
                            .set_ex_completion_context(ccw_core::vim::ExCompletionContext {
                                themes,
                                vaults,
                            });
                    }
                    // CommandLine / Search / ConfirmSubstitute already show their dedicated overlay.
                    let show_mode_overlay = cx
                        .global::<AppConfigGlobal>()
                        .0
                        .editor
                        .show_mode_change_overlay;
                    if show_mode_overlay
                        && matches!(
                            mode,
                            VimMode::Normal
                                | VimMode::Insert
                                | VimMode::Visual(_)
                                | VimMode::Replace
                        )
                        && pending_notice.is_none()
                    {
                        pending_notice = Some(TransientNotice::ModeChange(mode));
                    }
                }
                VimEffect::ShowStatus(status) => {
                    pending_notice = Some(TransientNotice::Status(status));
                }
                VimEffect::WriteClipboard(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                VimEffect::Scroll(cmd) => {
                    self.pending_scroll_cmd = Some(cmd);
                    explicit_scroll = true;
                }
                VimEffect::ExecuteEx(cmd) => {
                    if let Some(notice) = self.handle_ex_command(cmd, window, cx) {
                        pending_notice = Some(notice);
                    }
                }
                VimEffect::ProofNext => {
                    pending_notice = Some(self.navigate_proof_diagnostic(true, window, cx));
                }
                VimEffect::ProofPrev => {
                    pending_notice = Some(self.navigate_proof_diagnostic(false, window, cx));
                }
                VimEffect::ProofSuggest => {
                    if let Some(notice) = self.open_proof_quick_fix(window, cx) {
                        pending_notice = Some(notice);
                    }
                }
                VimEffect::ProofAddWord(word) => {
                    let msg = self.add_word_to_dictionary(word, cx);
                    pending_notice = Some(TransientNotice::Status(msg));
                }
            }
        }

        if align_scroll && !explicit_scroll {
            self.needs_typewriter_align = true;
        }
        if buffer_changed {
            self.sync_comments_with_buffer(cx);
            self.schedule_autosave(cx);
            self.schedule_proof(false, cx);
            self.schedule_stats(false, cx);
        }
        if let Some(notice) = pending_notice {
            self.show_transient_notice(notice, cx);
        } else {
            cx.notify();
        }
    }

    fn current_vault_and_dir_rel(
        &self,
        cx: &Context<Self>,
    ) -> Result<(Vault, String), StatusMessage> {
        let Some(vault) = cx.global::<AppVaultStore>().0.read(cx).vault() else {
            return Err(StatusMessage::error(
                "No active vault (open :library to add a vault)",
            ));
        };
        let current_dir = self
            .buffer
            .path()
            .and_then(|open_path| vault.rel_path_of(open_path))
            .map(|rel| VaultTree::parent_rel(&rel))
            .unwrap_or_else(|| self.library_pane.read(cx).target_parent_rel(cx));
        Ok((vault, current_dir))
    }

    fn ensure_left_pane_open_for_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.left_pane.is_visible() {
            self.apply_pane_event(PaneSide::Left, PaneEvent::ToggleByCommand, window, cx);
        }
    }

    fn reset_to_untitled_buffer(&mut self, cx: &mut Context<Self>) {
        self.autosave_task = None;
        self.buffer = TextBuffer::new();
        let _ = self.vim.enter_normal_mode(&mut self.buffer);
        self.markdown_cache.invalidate();
        self.markdown_cache.sync(&self.buffer);
        self.layout_cache.reset_for_document();
        self.scroll_y = 0.0;
        self.needs_typewriter_align = true;
        self.desired_x = None;
        self.marked_range = None;
        self.external_conflict = None;
        self.proof_ignored.clear();
        self.proof_quick_fix = None;
        self.dismiss_proof_hover(cx);
        self.hovered_proof_target = None;
        self.selected_proof_highlight = None;
        self.proof_report = ProofReport::empty(self.buffer.revision());
        self.load_doc_comments_and_archives(cx);
        self.schedule_proof(true, cx);
        self.schedule_stats(true, cx);

        self.library_pane.update(cx, |pane, cx| {
            pane.set_active_file_path(None, cx);
        });

        cx.global_mut::<AppStateGlobal>().0.last_open_file = None;
        let state = cx.global::<AppStateGlobal>().0.clone();
        let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);
        cx.notify();
    }

    fn handle_ex_command(
        &mut self,
        cmd: ExCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TransientNotice> {
        match cmd {
            ExCommand::Write { path } => {
                let is_save_as = path.is_some();
                let res = if let Some(p) = path {
                    self.buffer.save_as(PathBuf::from(p))
                } else {
                    self.buffer.save()
                };
                match res {
                    Ok(()) => {
                        self.external_conflict = None;
                        self.persist_comments_if_dirty();
                        if is_save_as {
                            self.load_doc_comments_and_archives(cx);
                        }
                        Some(TransientNotice::Status(StatusMessage::info("Written")))
                    }
                    Err(e) => Some(TransientNotice::Status(StatusMessage::error(format!(
                        "Save failed: {e}"
                    )))),
                }
            }
            ExCommand::Quit { force } => {
                if !force && self.buffer.is_dirty() && self.buffer.path().is_some() {
                    return Some(TransientNotice::Status(StatusMessage::error(
                        "E37: No write since last change (use :q! to override)",
                    )));
                }
                window.remove_window();
                None
            }
            ExCommand::WriteQuit { force, path } => {
                let save_res = if let Some(p) = path {
                    self.buffer.save_as(PathBuf::from(p))
                } else if self.buffer.path().is_some() {
                    self.buffer.save()
                } else {
                    Ok(())
                };
                match save_res {
                    Ok(()) => {
                        window.remove_window();
                        None
                    }
                    Err(e) if !force => Some(TransientNotice::Status(StatusMessage::error(
                        format!("Save failed: {e}"),
                    ))),
                    Err(_) => {
                        window.remove_window();
                        None
                    }
                }
            }
            ExCommand::Focus(target_mode) => {
                let current = cx.global::<AppConfigGlobal>().0.editor.focus_dimming;
                let next = target_mode.unwrap_or(match current {
                    FocusDimmingMode::Off => FocusDimmingMode::Sentence,
                    FocusDimmingMode::Sentence => FocusDimmingMode::Paragraph,
                    FocusDimmingMode::Paragraph => FocusDimmingMode::Off,
                });
                cx.global_mut::<AppConfigGlobal>().0.editor.focus_dimming = next;
                let cfg = cx.global::<AppConfigGlobal>().0.clone();
                let _ = cx.global::<AppPathsGlobal>().0.save_config(&cfg);
                let label = match next {
                    FocusDimmingMode::Off => "Focus: Off",
                    FocusDimmingMode::Sentence => "Focus: Sentence",
                    FocusDimmingMode::Paragraph => "Focus: Paragraph",
                };
                Some(TransientNotice::Status(StatusMessage::info(label)))
            }
            ExCommand::Render(target) => {
                let current = cx.global::<AppConfigGlobal>().0.editor.render_markdown;
                let next = target.unwrap_or(!current);
                cx.global_mut::<AppConfigGlobal>().0.editor.render_markdown = next;
                let cfg = cx.global::<AppConfigGlobal>().0.clone();
                let _ = cx.global::<AppPathsGlobal>().0.save_config(&cfg);
                self.needs_typewriter_align = true;
                crate::sync_other_editor_windows(window.window_handle(), false, false, true, cx);
                let label = if next {
                    "Rendered Markdown: On"
                } else {
                    "Rendered Markdown: Off"
                };
                Some(TransientNotice::Status(StatusMessage::info(label)))
            }
            ExCommand::Theme(name_opt) => {
                let themes_dir = cx.global::<AppPathsGlobal>().0.themes_dir();
                if let Some(name) = name_opt {
                    match Theme::load_by_name(&themes_dir, &name) {
                        Ok(loaded) => {
                            let loaded_name = loaded.name.clone();
                            cx.global_mut::<AppTheme>().0 = loaded;
                            cx.global_mut::<AppConfigGlobal>().0.appearance.theme_name =
                                loaded_name.clone();
                            let cfg = cx.global::<AppConfigGlobal>().0.clone();
                            let _ = cx.global::<AppPathsGlobal>().0.save_config(&cfg);
                            crate::sync_other_editor_windows(
                                window.window_handle(),
                                false,
                                false,
                                false,
                                cx,
                            );
                            Some(TransientNotice::Status(StatusMessage::info(format!(
                                "Theme: {loaded_name}"
                            ))))
                        }
                        Err(_) => Some(TransientNotice::Status(StatusMessage::error(format!(
                            "Theme not found: {name}"
                        )))),
                    }
                } else {
                    let available = Theme::list_available(&themes_dir).join(", ");
                    Some(TransientNotice::Status(StatusMessage::info(format!(
                        "Themes: {available}"
                    ))))
                }
            }
            ExCommand::Reload => match self.reload_active_file_from_disk(cx) {
                Ok(()) => Some(TransientNotice::Status(StatusMessage::info(
                    "Reloaded from disk",
                ))),
                Err(err) => Some(TransientNotice::Status(StatusMessage::error(format!(
                    "Reload failed: {err}"
                )))),
            },
            ExCommand::Settings => {
                self.open_settings(SettingsTab::General, window, cx);
                None
            }
            ExCommand::Find => {
                self.toggle_quick_switcher(window, cx);
                None
            }
            ExCommand::Library => {
                self.apply_pane_event(PaneSide::Left, PaneEvent::ToggleByCommand, window, cx);
                if self.left_pane.is_visible() {
                    let handle = self.library_pane.read(cx).focus_handle();
                    handle.focus(window);
                } else {
                    self.focus_handle.focus(window);
                }
                None
            }
            ExCommand::Vault(name_opt) => {
                if let Some(name) = name_opt {
                    let store = cx.global::<AppVaultStore>().0.clone();
                    match store.update(cx, |s, cx| s.switch_vault_by_name(&name, cx)) {
                        Ok(entry) => Some(TransientNotice::Status(StatusMessage::info(format!(
                            "Vault: {}",
                            entry.name
                        )))),
                        Err(_) => Some(TransientNotice::Status(StatusMessage::error(format!(
                            "Vault not found: {name}"
                        )))),
                    }
                } else {
                    let names: Vec<String> = cx
                        .global::<AppConfigGlobal>()
                        .0
                        .vaults
                        .iter()
                        .map(|v| v.name.clone())
                        .collect();
                    if names.is_empty() {
                        Some(TransientNotice::Status(StatusMessage::info(
                            "No vaults registered (open :library to add a vault folder)",
                        )))
                    } else {
                        Some(TransientNotice::Status(StatusMessage::info(format!(
                            "Vaults: {}",
                            names.join(", ")
                        ))))
                    }
                }
            }
            ExCommand::NewNote(name_opt) => {
                let (vault, current_dir) = match self.current_vault_and_dir_rel(cx) {
                    Ok(v) => v,
                    Err(msg) => return Some(TransientNotice::Status(msg)),
                };
                if let Some(raw_name) = name_opt {
                    let (parent_rel, leaf_name) =
                        match resolve_relative_vault_target(&current_dir, &raw_name) {
                            Ok(pair) => pair,
                            Err(err) => {
                                return Some(TransientNotice::Status(StatusMessage::error(
                                    format!("Create note failed: {err}"),
                                )));
                            }
                        };
                    let store = cx.global::<AppVaultStore>().0.clone();
                    match store.update(cx, |s, cx| s.create_note(&parent_rel, &leaf_name, cx)) {
                        Ok(created_path) => {
                            let display_rel = vault
                                .rel_path_of(&created_path)
                                .unwrap_or_else(|| leaf_name.clone());
                            self.open_file_in_current_window(created_path, window, cx);
                            Some(TransientNotice::Status(StatusMessage::info(format!(
                                "Created {display_rel}"
                            ))))
                        }
                        Err(err) => Some(TransientNotice::Status(StatusMessage::error(format!(
                            "Create note failed: {err}"
                        )))),
                    }
                } else {
                    self.ensure_left_pane_open_for_prompt(window, cx);
                    self.library_pane.update(cx, |pane, cx| {
                        pane.prompt_new_note_in(current_dir, window, cx);
                    });
                    None
                }
            }
            ExCommand::NewFolder(name_opt) => {
                let (vault, current_dir) = match self.current_vault_and_dir_rel(cx) {
                    Ok(v) => v,
                    Err(msg) => return Some(TransientNotice::Status(msg)),
                };
                if let Some(raw_name) = name_opt {
                    let (parent_rel, leaf_name) =
                        match resolve_relative_vault_target(&current_dir, &raw_name) {
                            Ok(pair) => pair,
                            Err(err) => {
                                return Some(TransientNotice::Status(StatusMessage::error(
                                    format!("Create folder failed: {err}"),
                                )));
                            }
                        };
                    let store = cx.global::<AppVaultStore>().0.clone();
                    match store.update(cx, |s, cx| s.create_folder(&parent_rel, &leaf_name, cx)) {
                        Ok(created_path) => {
                            let display_rel = vault
                                .rel_path_of(&created_path)
                                .unwrap_or_else(|| leaf_name.clone());
                            self.library_pane.update(cx, |pane, cx| {
                                pane.expand_and_select_rel(&display_rel, true, cx);
                            });
                            Some(TransientNotice::Status(StatusMessage::info(format!(
                                "Created folder {display_rel}"
                            ))))
                        }
                        Err(err) => Some(TransientNotice::Status(StatusMessage::error(format!(
                            "Create folder failed: {err}"
                        )))),
                    }
                } else {
                    self.ensure_left_pane_open_for_prompt(window, cx);
                    self.library_pane.update(cx, |pane, cx| {
                        pane.prompt_new_folder_in(current_dir, window, cx);
                    });
                    None
                }
            }
            ExCommand::Rename(new_name_opt) => {
                let Some(vault) = cx.global::<AppVaultStore>().0.read(cx).vault() else {
                    return Some(TransientNotice::Status(StatusMessage::error(
                        "No active vault (open :library to add a vault)",
                    )));
                };
                let Some(rel_path) = self.buffer.path().and_then(|p| vault.rel_path_of(p)) else {
                    return Some(TransientNotice::Status(StatusMessage::error(
                        "Current file is not in the active vault",
                    )));
                };
                if let Some(new_name) = new_name_opt {
                    self.flush_save();
                    let store = cx.global::<AppVaultStore>().0.clone();
                    match store.update(cx, |s, cx| s.rename_entry(&rel_path, &new_name, cx)) {
                        Ok((_old_path, new_path)) => {
                            let display = vault
                                .rel_path_of(&new_path)
                                .unwrap_or_else(|| new_name.clone());
                            Some(TransientNotice::Status(StatusMessage::info(format!(
                                "Renamed to {display}"
                            ))))
                        }
                        Err(err) => Some(TransientNotice::Status(StatusMessage::error(format!(
                            "Rename failed: {err}"
                        )))),
                    }
                } else {
                    let initial_name = rel_path
                        .rsplit('/')
                        .next()
                        .map(strip_md_extension)
                        .unwrap_or("")
                        .to_string();
                    self.ensure_left_pane_open_for_prompt(window, cx);
                    self.library_pane.update(cx, |pane, cx| {
                        pane.expand_and_select_rel(&rel_path, false, cx);
                        pane.prompt_rename_rel(rel_path, false, initial_name, window, cx);
                    });
                    None
                }
            }
            ExCommand::Delete(target_opt) => {
                let (vault, current_dir) = match self.current_vault_and_dir_rel(cx) {
                    Ok(v) => v,
                    Err(msg) => return Some(TransientNotice::Status(msg)),
                };
                let target_rel = if let Some(raw_target) = target_opt {
                    match vault.resolve_existing_target(&current_dir, &raw_target) {
                        Ok(rel) => rel,
                        Err(err) => {
                            return Some(TransientNotice::Status(StatusMessage::error(format!(
                                "Trash failed: {err}"
                            ))));
                        }
                    }
                } else {
                    match self.buffer.path().and_then(|p| vault.rel_path_of(p)) {
                        Some(rel) => rel,
                        None => {
                            return Some(TransientNotice::Status(StatusMessage::error(
                                "Current file is not in the active vault",
                            )));
                        }
                    }
                };

                let target_abs = vault.root().join(&target_rel);
                let prev_open_path = self.buffer.path().map(Path::to_path_buf);
                let affects_open_file = prev_open_path.as_deref().is_some_and(|open| {
                    Self::same_path(open, &target_abs) || open.starts_with(&target_abs)
                });
                if affects_open_file {
                    self.buffer.set_path(None);
                }

                let store = cx.global::<AppVaultStore>().0.clone();
                match store.update(cx, |s, cx| s.delete_to_trash(&target_rel, cx)) {
                    Ok(_) => {
                        if affects_open_file {
                            self.reset_to_untitled_buffer(cx);
                        }
                        Some(TransientNotice::Status(StatusMessage::info(format!(
                            "Moved '{target_rel}' to Trash"
                        ))))
                    }
                    Err(err) => {
                        if affects_open_file {
                            self.buffer.set_path(prev_open_path);
                        }
                        Some(TransientNotice::Status(StatusMessage::error(format!(
                            "Trash failed: {err}"
                        ))))
                    }
                }
            }
            ExCommand::Onboarding => {
                let store = cx.global::<AppVaultStore>().0.clone();
                match store.update(cx, |s, cx| s.create_onboarding_note(cx)) {
                    Ok(None) => None,
                    Ok(Some((_, true))) => Some(TransientNotice::Status(StatusMessage::info(
                        "Created Onboarding.md",
                    ))),
                    Ok(Some((_, false))) => Some(TransientNotice::Status(StatusMessage::info(
                        "Onboarding.md already exists",
                    ))),
                    Err(err) => Some(TransientNotice::Status(StatusMessage::error(format!(
                        "Onboarding failed: {err}"
                    )))),
                }
            }
            ExCommand::FormatTable => {
                self.markdown_cache.sync(&self.buffer);
                let doc_snapshot = self.markdown_cache.document().clone();
                if format_table_at_cursor(&mut self.buffer, &doc_snapshot) {
                    self.after_buffer_formatted(cx);
                    Some(TransientNotice::Status(StatusMessage::info(
                        "Formatted Markdown table",
                    )))
                } else {
                    Some(TransientNotice::Status(StatusMessage::info(
                        "Place cursor inside a Markdown table to format",
                    )))
                }
            }
            ExCommand::Export { path } => self.export_to_docx(path, cx),
            ExCommand::Proof => {
                self.toggle_right_tab(RightTab::Proof, window, cx);
                None
            }
            ExCommand::ResetIgnored => Some(TransientNotice::Status(self.reset_proof_ignores(cx))),
            ExCommand::Stats => {
                self.toggle_right_tab(RightTab::Stats, window, cx);
                None
            }
            ExCommand::Comments => {
                self.toggle_right_tab(RightTab::Comments, window, cx);
                None
            }
            ExCommand::Comment { from_visual } => {
                self.start_new_comment_composer(from_visual, window, cx)
            }
            ExCommand::Archive => {
                self.toggle_right_tab(RightTab::Archive, window, cx);
                None
            }
            ExCommand::Snapshot { label, from_visual } => {
                if from_visual {
                    Some(self.create_snippet(true, label, cx))
                } else {
                    Some(self.create_snapshot(label, cx))
                }
            }
            ExCommand::NoHighlight | ExCommand::GotoLine(_) | ExCommand::Substitute(_) => None,
        }
    }

    fn clear_mouse_selection_state(&mut self) {
        self.is_selecting = false;
        self.drag_active = false;
        self.drag_origin_pos = None;
        self.last_drag_pos = None;
        self.drag_autoscroll_task = None;
    }

    fn update_drag_selection_at(
        &mut self,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let offset = self.window_point_to_byte(pos, window, cx);

        // Clicking inside an anchored comment range syncs selection with the Comments tab.
        let clicked_comment = self
            .comments
            .comment_at_offset(offset, self.show_resolved_comments)
            .map(|c| c.record.id.clone());
        if self.selected_comment_id != clicked_comment {
            self.selected_comment_id = clicked_comment.clone();
            self.tools_pane.update(cx, |pane, cx| {
                pane.sync_selected_comment_id(clicked_comment, cx);
            });
        }

        if offset != self.drag_anchor || matches!(self.vim.mode(), VimMode::Visual(_)) {
            let effects = self.vim.set_visual_selection(
                &mut self.buffer,
                VisualKind::Char,
                self.drag_anchor,
                offset,
            );
            self.process_vim_effects_without_scroll_align(effects, window, cx);
        }
    }

    fn sync_drag_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_selecting || !self.drag_active {
            self.drag_autoscroll_task = None;
            return;
        }
        let Some(pos) = self.last_drag_pos else {
            self.drag_autoscroll_task = None;
            return;
        };
        let velocity = drag_autoscroll_velocity_px_per_sec(
            f32::from(pos.y),
            f32::from(self.last_bounds.origin.y),
            f32::from(self.last_bounds.size.height),
            self.layout_cache.line_height_px(),
        );
        let max_scroll = self.layout_cache.total_height_px().max(0.0);
        let can_scroll = (velocity < 0.0 && self.scroll_y > 0.0)
            || (velocity > 0.0 && self.scroll_y < max_scroll);
        if !can_scroll {
            self.drag_autoscroll_task = None;
            return;
        }
        if self.drag_autoscroll_task.is_some() {
            return;
        }

        self.drag_autoscroll_task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut last_tick = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(DRAG_AUTOSCROLL_TICK_MS))
                    .await;
                let now = Instant::now();
                let dt = now.duration_since(last_tick).as_secs_f32().min(0.05);
                last_tick = now;

                let keep_going = this
                    .update_in(cx, |view, window, cx| {
                        if !view.is_selecting || !view.drag_active {
                            view.drag_autoscroll_task = None;
                            return false;
                        }
                        let Some(pos) = view.last_drag_pos else {
                            view.drag_autoscroll_task = None;
                            return false;
                        };
                        let velocity = drag_autoscroll_velocity_px_per_sec(
                            f32::from(pos.y),
                            f32::from(view.last_bounds.origin.y),
                            f32::from(view.last_bounds.size.height),
                            view.layout_cache.line_height_px(),
                        );
                        if velocity == 0.0 {
                            view.drag_autoscroll_task = None;
                            return false;
                        }
                        let max_scroll = view.layout_cache.total_height_px().max(0.0);
                        let next_scroll = (view.scroll_y + velocity * dt).clamp(0.0, max_scroll);
                        if (next_scroll - view.scroll_y).abs() < 0.01 {
                            view.drag_autoscroll_task = None;
                            return false;
                        }
                        view.scroll_y = next_scroll;
                        view.needs_typewriter_align = false;
                        view.update_drag_selection_at(pos, window, cx);
                        true
                    })
                    .unwrap_or(false);

                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        self.drag_autoscroll_task = None;
        self.dismiss_proof_hover(cx);
        self.focus_handle.focus(window);
        self.desired_x = None;

        let now = Instant::now();
        let is_multi_click = self.last_click_time.is_some_and(|t| {
            now.duration_since(t) <= Duration::from_millis(400)
                && self.last_click_pos.is_some_and(|prev| {
                    let dx = f32::from(event.position.x) - f32::from(prev.x);
                    let dy = f32::from(event.position.y) - f32::from(prev.y);
                    (dx * dx + dy * dy) <= 36.0
                })
        });
        if is_multi_click {
            self.click_count = (self.click_count % 3) + 1;
        } else {
            self.click_count = 1;
        }
        self.last_click_time = Some(now);
        self.last_click_pos = Some(event.position);

        let click_action =
            self.window_point_to_click(event.position, event.modifiers.platform, window, cx);
        let offset = match click_action {
            CanvasClickAction::OpenLink { url } => {
                self.clear_mouse_selection_state();
                self.open_external_url(&url, cx);
                return;
            }
            CanvasClickAction::OpenLocalFile { path } => {
                self.clear_mouse_selection_state();
                self.open_local_file(&path, cx);
                return;
            }
            CanvasClickAction::OpenWikiLink { target } => {
                self.clear_mouse_selection_state();
                self.open_wikilink_target(&target, window, cx);
                return;
            }
            CanvasClickAction::JumpToFootnote { label } => {
                self.clear_mouse_selection_state();
                self.jump_to_footnote(&label, cx);
                return;
            }
            CanvasClickAction::ToggleCheckbox { doc_check_byte } => {
                if event.modifiers.shift {
                    doc_check_byte
                } else {
                    self.clear_mouse_selection_state();
                    self.toggle_task_checkbox_at(doc_check_byte, cx);
                    return;
                }
            }
            CanvasClickAction::MoveCursor { byte_offset } => byte_offset,
        };

        // Clicking inside an anchored comment range syncs selection with the Comments tab.
        let clicked_comment = self
            .comments
            .comment_at_offset(offset, self.show_resolved_comments)
            .map(|c| c.record.id.clone());
        if self.selected_comment_id != clicked_comment {
            self.selected_comment_id = clicked_comment.clone();
            self.tools_pane.update(cx, |pane, cx| {
                pane.sync_selected_comment_id(clicked_comment, cx);
            });
        }

        let effects = match self.click_count {
            2 => {
                let word = self.buffer.word_range_at(offset);
                let head = if word.end > word.start {
                    self.buffer.prev_char_boundary(word.end)
                } else {
                    word.start
                };
                self.clear_mouse_selection_state();
                self.vim
                    .set_visual_selection(&mut self.buffer, VisualKind::Char, word.start, head)
            }
            3 => {
                let line = self.buffer.byte_to_line(offset);
                let range = self.buffer.line_content_byte_range(line);
                self.clear_mouse_selection_state();
                self.vim.set_visual_selection(
                    &mut self.buffer,
                    VisualKind::Line,
                    range.start,
                    range.start,
                )
            }
            _ => {
                if event.modifiers.shift {
                    let anchor = self.buffer.cursor();
                    self.drag_anchor = anchor;
                    self.is_selecting = true;
                    self.drag_active = true;
                    self.drag_origin_pos = Some(event.position);
                    self.last_drag_pos = Some(event.position);
                    self.vim.set_visual_selection(
                        &mut self.buffer,
                        VisualKind::Char,
                        anchor,
                        offset,
                    )
                } else {
                    self.drag_anchor = offset;
                    self.is_selecting = true;
                    self.drag_active = false;
                    self.drag_origin_pos = Some(event.position);
                    self.last_drag_pos = Some(event.position);
                    if self.vim.mode() == VimMode::Insert {
                        self.buffer.set_cursor(offset);
                        Vec::new()
                    } else {
                        self.buffer.set_cursor(offset);
                        self.vim.enter_normal_mode(&mut self.buffer)
                    }
                }
            }
        };

        // Keep the viewport steady under the pointer on mouse clicks so the document
        // never jumps out from under the cursor before mouse-up or multi-click.
        self.process_vim_effects_without_scroll_align(effects, window, cx);
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.alt_modifier_down = event.modifiers.alt;
        self.sync_left_drag_lock(window, cx);

        if let Some(side) = self.resizing_pane {
            if !event.dragging() {
                self.resizing_pane = None;
                self.apply_pane_event(side, PaneEvent::ResizeEnd, window, cx);
                let state = cx.global::<AppStateGlobal>().0.clone();
                let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);
                return;
            }
            let win_w = f32::from(window.viewport_size().width).max(1.0);
            let mouse_x = f32::from(event.position.x);
            match side {
                PaneSide::Left => {
                    self.left_pane.set_width(mouse_x, Some(win_w));
                    cx.global_mut::<AppStateGlobal>().0.left_pane_width_px =
                        self.left_pane.width_px;
                }
                PaneSide::Right => {
                    self.right_pane.set_width(win_w - mouse_x, Some(win_w));
                    cx.global_mut::<AppStateGlobal>().0.right_pane_width_px =
                        self.right_pane.width_px;
                }
            }
            cx.notify();
            return;
        }

        if !self.is_selecting {
            let mx = f32::from(event.position.x);
            let win_w = f32::from(window.viewport_size().width).max(1.0);
            if self.left_pane.is_visible()
                && self.left_pane.pointer_inside()
                && mx <= self.left_pane.width_px
                && self.can_focus_pane_on_hover(cx)
                && !self.is_pane_focused(PaneSide::Left, window, cx)
            {
                self.focus_pane(PaneSide::Left, window, cx);
            } else if self.right_pane.is_visible()
                && self.right_pane.pointer_inside()
                && mx >= win_w - self.right_pane.width_px
                && self.can_focus_pane_on_hover(cx)
                && !self.is_pane_focused(PaneSide::Right, window, cx)
            {
                self.focus_pane(PaneSide::Right, window, cx);
            }
            self.update_proof_hover_on_mouse_move(event, window, cx);
            return;
        }
        if !event.dragging() {
            self.clear_mouse_selection_state();
            self.update_proof_hover_on_mouse_move(event, window, cx);
            return;
        }

        self.last_drag_pos = Some(event.position);
        if !self.drag_active {
            let crossed = self
                .drag_origin_pos
                .is_none_or(|origin| exceeds_drag_threshold(origin, event.position));
            if !crossed {
                return;
            }
            self.drag_active = true;
        }

        self.update_drag_selection_at(event.position, window, cx);
        self.sync_drag_autoscroll(window, cx);
    }

    /// Hold the left pane open while a drag is in progress. GPUI reports `on_hover` as left
    /// for every element during a drag, which would otherwise schedule an auto-hide.
    fn sync_left_drag_lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dragging = cx.has_active_drag();
        self.set_left_drag_lock(dragging, window, cx);
    }

    fn set_left_drag_lock(&mut self, dragging: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.left_drag_locked == dragging {
            return;
        }
        self.left_drag_locked = dragging;
        let locked = dragging || self.library_pane.read(cx).interaction_locked();
        let effect = self.left_pane.set_interaction_lock(locked);
        self.handle_pane_effect(PaneSide::Left, effect, window, cx);
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The drag ends on mouse-up (its handlers run before GPUI clears the drag).
        // If the pointer was released inside the left pane, restore its hover state before
        // releasing the drag lock so dropping inside the Library doesn't schedule an auto-hide.
        if self.left_drag_locked && self.left_pane.is_visible() {
            let vp = window.viewport_size();
            let px_x = f32::from(event.position.x);
            let px_y = f32::from(event.position.y);
            if px_x >= 0.0
                && px_x <= self.left_pane.width_px
                && px_y >= 0.0
                && px_y <= f32::from(vp.height)
            {
                self.apply_pane_event(PaneSide::Left, PaneEvent::PointerEnteredPane, window, cx);
            }
        }
        self.set_left_drag_lock(false, window, cx);
        self.finish_mouse_up(window, cx);
    }

    fn on_mouse_up_out(
        &mut self,
        _event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_left_drag_lock(false, window, cx);
        self.finish_mouse_up(window, cx);
    }

    fn finish_mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(side) = self.resizing_pane.take() {
            self.apply_pane_event(side, PaneEvent::ResizeEnd, window, cx);
            let state = cx.global::<AppStateGlobal>().0.clone();
            let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);
        }
        self.clear_mouse_selection_state();
    }

    fn on_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lh = self.layout_cache.line_height_px();
        let delta_y = match event.delta {
            ScrollDelta::Pixels(p) => f32::from(p.y),
            ScrollDelta::Lines(l) => l.y * lh * 2.0,
        };
        let max_scroll = self.layout_cache.total_height_px().max(0.0);
        self.scroll_y = (self.scroll_y - delta_y).clamp(0.0, max_scroll);
        self.needs_typewriter_align = false;
        self.dismiss_proof_hover(cx);
        self.hovered_proof_target = None;
        cx.notify();
    }

    /// Capture-phase key handler so Vim modes, pending Vim sequences, and Vim command/search triggers
    /// (`:`, `/`, `?`) always take priority over side-pane keybinds.
    fn on_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.platform
            || self.any_modal_open()
            || self.any_pane_has_text_input(cx)
        {
            return;
        }

        // If the editor already has focus, let the normal bubble-phase `on_key_down` (and macOS IME) handle it.
        if self.focus_handle.is_focused(window) {
            return;
        }

        let starts_vim_command = translate_gpui_keystroke(event, false).is_some_and(|ki| {
            !ki.modifiers.ctrl
                && !ki.modifiers.alt
                && matches!(ki.code, KeyCode::Char(':' | '/' | '?'))
        });

        if self.vim_owns_keyboard() || starts_vim_command {
            self.clear_pane_pending_keys(PaneSide::Left, cx);
            self.clear_pane_pending_keys(PaneSide::Right, cx);
            self.focus_handle.focus(window);
            self.on_key_down(event, window, cx);
            cx.stop_propagation();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_hover_popover_key(event, window, cx) {
            cx.stop_propagation();
            return;
        }

        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        // Preserve all bound macOS Cmd shortcuts (Cmd+C/V/X/Z/Shift+Z/S/A/P/,/N/Shift+N/W/Q).
        if mods.platform {
            if !mods.control
                && !mods.alt
                && !mods.shift
                && matches!(self.vim.mode(), VimMode::Normal | VimMode::Visual(_))
                && !self.vim.expects_literal_char()
                && matches!(key, "h" | "l")
            {
                if let Some(ch) = key.chars().next() {
                    self.dispatch_vim_key(KeyInput::meta_char(ch), window, cx);
                    cx.stop_propagation();
                }
                return;
            }
            if self.vim.mode() == VimMode::Insert {
                match key {
                    "backspace" => {
                        let head = self.buffer.cursor();
                        let line = self.buffer.byte_to_line(head);
                        let start = self.buffer.line_content_byte_range(line).start;
                        if start < head {
                            self.buffer.replace_range(start..head, "");
                        } else {
                            self.buffer.backspace();
                        }
                        self.after_edit(cx);
                        cx.stop_propagation();
                    }
                    "left" => {
                        self.buffer.move_line_start(mods.shift);
                        self.needs_typewriter_align = true;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "right" => {
                        self.buffer.move_line_end(mods.shift);
                        self.needs_typewriter_align = true;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "up" => {
                        self.buffer.move_doc_start(mods.shift);
                        self.needs_typewriter_align = true;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "down" => {
                        self.buffer.move_doc_end(mods.shift);
                        self.needs_typewriter_align = true;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }
            return;
        }

        let mode = self.vim.mode();

        // In Insert mode, let printable non-Ctrl characters flow through macOS IME
        // (`EntityInputHandler`) so dead keys, accents, and international input work natively.
        if mode == VimMode::Insert && !mods.control {
            match key {
                "up" | "down" | "pageup" | "pagedown" => {
                    let delta: isize = match key {
                        "up" => -1,
                        "down" => 1,
                        "pageup" => -((self.viewport_height / self.layout_cache.line_height_px())
                            .floor() as isize)
                            .max(1),
                        _ => ((self.viewport_height / self.layout_cache.line_height_px()).floor()
                            as isize)
                            .max(1),
                    };
                    self.markdown_cache.sync(&self.buffer);
                    let (focus_mode, render_markdown) = {
                        let e = &cx.global::<AppConfigGlobal>().0.editor;
                        (e.focus_dimming, e.render_markdown)
                    };
                    let visual_range = self.current_visual_reveal_range();
                    let markdown = self.markdown_cache.document();
                    let focus_range = active_focus_range(&self.buffer, markdown, focus_mode);
                    let active_reveal = render_markdown
                        .then(|| ActiveReveal::compute(&self.buffer, markdown, visual_range));
                    let proof_diagnostics = Self::active_proof_slice(&self.proof_report, cx);
                    let layout_ctx = LayoutContext {
                        buffer: &self.buffer,
                        markdown,
                        focus_range: focus_range.as_ref(),
                        proof_diagnostics,
                        render_markdown,
                        active_reveal: active_reveal.as_ref(),
                    };
                    let (new_offset, x) = self.layout_cache.move_vertical_visual(
                        self.buffer.cursor(),
                        delta,
                        self.desired_x,
                        layout_ctx,
                        window,
                    );
                    self.desired_x = Some(x);
                    self.buffer.move_head(new_offset, mods.shift);
                    self.needs_typewriter_align = true;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "escape" | "enter" | "backspace" | "delete" | "tab" | "left" | "right" | "home"
                | "end" => {
                    if let Some(input) = translate_gpui_keystroke(event, false) {
                        self.dispatch_vim_key(input, window, cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                _ => {
                    // Let macOS IME (`EntityInputHandler`) insert the typed text.
                    return;
                }
            }
        }

        // All other modes (Normal, Visual, Replace, CommandLine, Search, ConfirmSubstitute)
        // plus Ctrl shortcuts in Insert mode route directly through `VimEngine`.
        let use_alt_motion_keys = !self.vim.expects_literal_char();
        if let Some(input) = translate_gpui_keystroke(event, use_alt_motion_keys) {
            self.dispatch_vim_key(input, window, cx);
            cx.stop_propagation();
        }
    }

    fn export_to_docx(
        &mut self,
        path_arg: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<TransientNotice> {
        let markdown = self.buffer.text();
        let current_doc_path = self.buffer.path().map(Path::to_path_buf);
        let base_dir = current_doc_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let default_dir = base_dir
            .clone()
            .unwrap_or_else(|| cx.global::<AppPathsGlobal>().0.default_export_dir());
        // Images resolve against the note's folder, then the vault root (as in Rendered mode).
        let vault_root = self
            .active_doc_vault
            .as_ref()
            .map(|(vault, _)| vault.root().to_path_buf())
            .or_else(|| {
                current_doc_path.as_deref().and_then(|path| {
                    find_vault_containing_path(&cx.global::<AppConfigGlobal>().0, path)
                        .map(|entry| entry.path.clone())
                })
            });
        let opts = DocxExportOptions {
            title: None,
            base_dir,
            vault_root,
        };

        if let Some(raw_path) = path_arg {
            let dest = resolve_export_path(&raw_path, current_doc_path.as_deref(), &default_dir);
            return match export_markdown_to_docx(&markdown, &dest, &opts) {
                Ok(()) => {
                    let fname = dest
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("document.docx");
                    Some(TransientNotice::Status(StatusMessage::info(format!(
                        "Exported '{fname}'"
                    ))))
                }
                Err(err) => Some(TransientNotice::Status(StatusMessage::error(format!(
                    "Export failed: {err}"
                )))),
            };
        }

        let suggested = suggested_export_filename(current_doc_path.as_deref());
        let receiver = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut dest))) = receiver.await {
                let has_docx_ext = dest
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("docx"));
                if !has_docx_ext {
                    let mut os = dest.into_os_string();
                    os.push(".docx");
                    dest = PathBuf::from(os);
                }
                let result = export_markdown_to_docx(&markdown, &dest, &opts);
                let _ = this.update(cx, |view, cx| match result {
                    Ok(()) => {
                        let fname = dest
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("document.docx");
                        view.show_transient_notice(
                            TransientNotice::Status(StatusMessage::info(format!(
                                "Exported '{fname}'"
                            ))),
                            cx,
                        );
                    }
                    Err(err) => {
                        view.show_transient_notice(
                            TransientNotice::Status(StatusMessage::error(format!(
                                "Export failed: {err}"
                            ))),
                            cx,
                        );
                    }
                });
            }
        })
        .detach();
        None
    }

    fn on_save(&mut self, _: &Save, _window: &mut Window, cx: &mut Context<Self>) {
        self.flush_save();
        self.external_conflict = None;
        self.show_transient_notice(TransientNotice::Status(StatusMessage::info("Written")), cx);
    }

    fn on_export_docx(&mut self, _: &ExportDocx, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(notice) = self.export_to_docx(None, cx) {
            self.show_transient_notice(notice, cx);
        }
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_settings(window, cx);
    }

    fn on_quick_switcher(
        &mut self,
        _: &QuickSwitcher,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_quick_switcher(window, cx);
    }

    fn on_undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.vim.mode() == VimMode::Insert {
            let _ = self.vim.enter_normal_mode(&mut self.buffer);
        }
        if self.buffer.undo() {
            let effects = self.vim.enter_normal_mode(&mut self.buffer);
            self.after_edit(cx);
            self.process_vim_effects(effects, window, cx);
        }
    }

    fn on_redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            let effects = self.vim.enter_normal_mode(&mut self.buffer);
            self.after_edit(cx);
            self.process_vim_effects(effects, window, cx);
        }
    }

    fn on_copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        let text = self.vim.selected_text(&self.buffer);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            self.vim
                .registers
                .write_yank(Some('+'), ccw_core::vim::RegisterContent::charwise(text));
        }
    }

    fn on_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.vim.mode(), VimMode::Visual(_)) {
            let text = self.vim.selected_text(&self.buffer);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                // Execute `"+d` semantics cleanly via `d` in Visual mode.
                self.dispatch_vim_key(KeyInput::char('d'), window, cx);
            }
        } else {
            let text = self.buffer.selected_text();
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                self.vim
                    .registers
                    .write_delete(Some('+'), ccw_core::vim::RegisterContent::charwise(text));
                self.buffer.end_edit_group();
                let range = self.buffer.selection().range();
                self.buffer.replace_range(range, "");
                self.after_edit(cx);
            }
        }
    }

    fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard()
            && let Some(text) = item.text()
        {
            match self.vim.mode() {
                VimMode::Insert => {
                    self.buffer.insert_at_selection(&text);
                    self.vim.record_ime_text(&text);
                    self.after_edit(cx);
                }
                VimMode::CommandLine | VimMode::Search(_) => {
                    for ch in text.chars().filter(|c| *c != '\n' && *c != '\r') {
                        self.dispatch_vim_key(KeyInput::char(ch), window, cx);
                    }
                }
                _ => {
                    self.dispatch_vim_key(KeyInput::char('"'), window, cx);
                    self.dispatch_vim_key(KeyInput::char('+'), window, cx);
                    self.dispatch_vim_key(KeyInput::char('p'), window, cx);
                }
            }
        }
    }

    fn on_select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        let end = self.buffer.len_bytes().saturating_sub(1);
        let effects = self
            .vim
            .set_visual_selection(&mut self.buffer, VisualKind::Char, 0, end);
        self.process_vim_effects(effects, window, cx);
        if self.vim_owns_keyboard()
            && !self.focus_handle.is_focused(window)
            && !self.any_modal_open()
        {
            self.focus_handle.focus(window);
        }
    }

    fn after_buffer_formatted(&mut self, cx: &mut Context<Self>) {
        self.sync_comments_with_buffer(cx);
        self.schedule_autosave(cx);
        self.schedule_proof(false, cx);
        self.schedule_stats(false, cx);
        self.needs_typewriter_align = true;
        cx.notify();
    }

    fn apply_inline_format(&mut self, delim: &str, cx: &mut Context<Self>) {
        if toggle_inline_format(&mut self.buffer, delim) {
            self.after_buffer_formatted(cx);
        }
    }

    fn on_format_bold(&mut self, _: &FormatBold, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_inline_format("**", cx);
    }

    fn on_format_italic(&mut self, _: &FormatItalic, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_inline_format("*", cx);
    }

    fn on_format_strikethrough(
        &mut self,
        _: &FormatStrikethrough,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_inline_format("~~", cx);
    }

    fn on_format_highlight(&mut self, _: &FormatHighlight, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_inline_format("==", cx);
    }

    fn on_format_inline_code(
        &mut self,
        _: &FormatInlineCode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_inline_format("`", cx);
    }

    fn on_format_inline_math(
        &mut self,
        _: &FormatInlineMath,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_inline_format("$", cx);
    }

    fn on_format_link(&mut self, _: &FormatLink, _: &mut Window, cx: &mut Context<Self>) {
        if insert_or_wrap_link(&mut self.buffer) {
            self.after_buffer_formatted(cx);
        }
    }

    fn apply_heading(&mut self, level: u8, cx: &mut Context<Self>) {
        if set_heading_level(&mut self.buffer, level) {
            self.after_buffer_formatted(cx);
        }
    }

    fn on_format_heading_1(&mut self, _: &FormatHeading1, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_heading(1, cx);
    }
    fn on_format_heading_2(&mut self, _: &FormatHeading2, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_heading(2, cx);
    }
    fn on_format_heading_3(&mut self, _: &FormatHeading3, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_heading(3, cx);
    }
    fn on_format_heading_4(&mut self, _: &FormatHeading4, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_heading(4, cx);
    }
    fn on_format_heading_5(&mut self, _: &FormatHeading5, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_heading(5, cx);
    }
    fn on_format_heading_6(&mut self, _: &FormatHeading6, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_heading(6, cx);
    }
    fn on_format_heading_clear(
        &mut self,
        _: &FormatHeadingClear,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_heading(0, cx);
    }

    fn on_format_blockquote(
        &mut self,
        _: &FormatBlockquote,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if toggle_line_prefix(&mut self.buffer, "> ") {
            self.after_buffer_formatted(cx);
        }
    }

    fn on_format_bullet_list(
        &mut self,
        _: &FormatBulletList,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if toggle_line_prefix(&mut self.buffer, "- ") {
            self.after_buffer_formatted(cx);
        }
    }

    fn on_format_task_list(&mut self, _: &FormatTaskList, _: &mut Window, cx: &mut Context<Self>) {
        if toggle_line_prefix(&mut self.buffer, "- [ ] ") {
            self.after_buffer_formatted(cx);
        }
    }

    fn on_format_table(&mut self, _: &FormatTable, _: &mut Window, cx: &mut Context<Self>) {
        self.markdown_cache.sync(&self.buffer);
        let doc_snapshot = self.markdown_cache.document().clone();
        if format_table_at_cursor(&mut self.buffer, &doc_snapshot) {
            self.after_buffer_formatted(cx);
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::info("Formatted Markdown table")),
                cx,
            );
        } else {
            self.show_transient_notice(
                TransientNotice::Status(StatusMessage::info(
                    "Place cursor inside a Markdown table to format",
                )),
                cx,
            );
        }
    }

    fn apply_block_template(&mut self, template: MarkdownBlockTemplate, cx: &mut Context<Self>) {
        if insert_markdown_block(&mut self.buffer, template) {
            self.after_buffer_formatted(cx);
        }
    }

    fn on_insert_hr(&mut self, _: &InsertHorizontalRule, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_block_template(MarkdownBlockTemplate::HorizontalRule, cx);
    }

    fn on_insert_code_block(
        &mut self,
        _: &InsertCodeBlock,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_block_template(MarkdownBlockTemplate::CodeBlock, cx);
    }

    fn on_insert_callout(&mut self, _: &InsertCallout, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_block_template(MarkdownBlockTemplate::CalloutNote, cx);
    }

    fn on_insert_table(&mut self, _: &InsertTable, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_block_template(MarkdownBlockTemplate::Table, cx);
    }

    fn on_insert_math_block(
        &mut self,
        _: &InsertMathBlock,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_block_template(MarkdownBlockTemplate::MathBlock, cx);
    }

    fn on_insert_footnote(&mut self, _: &InsertFootnote, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_block_template(MarkdownBlockTemplate::Footnote, cx);
    }
}

/// Convert a GPUI `KeyDownEvent` into a platform-agnostic `ccw_core::vim::KeyInput`.
fn translate_gpui_keystroke(event: &KeyDownEvent, use_alt_motion_keys: bool) -> Option<KeyInput> {
    let ks = &event.keystroke;
    let mut mods = Modifiers {
        ctrl: ks.modifiers.control,
        shift: ks.modifiers.shift,
        alt: ks.modifiers.alt,
        meta: ks.modifiers.platform,
    };

    let code = match ks.key.as_str() {
        "escape" => KeyCode::Escape,
        "enter" => KeyCode::Enter,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "tab" => KeyCode::Tab,
        "backtab" => {
            mods.shift = true;
            KeyCode::Tab
        }
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "space" if mods.ctrl => KeyCode::Char(' '),
        other => {
            if mods.ctrl {
                // When Ctrl is held, `key_char` may be a control byte (e.g. \u{16}); use `key`.
                let mut chars = other.chars();
                let ch = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                KeyCode::Char(ch)
            } else if use_alt_motion_keys && mods.alt && !mods.meta && matches!(other, "h" | "l") {
                // On macOS, Option+h/l produces composed glyphs in `key_char` (e.g. `˙`/`¬`);
                // preserve the base key so Vim Normal/Visual word motions trigger cleanly.
                KeyCode::Char(other.chars().next()?)
            } else if let Some(kc) = ks.key_char.as_deref() {
                let ch = kc.chars().next()?;
                KeyCode::Char(ch)
            } else if other == "space" {
                KeyCode::Char(' ')
            } else {
                let mut chars = other.chars();
                let ch = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                let final_ch = if mods.shift {
                    ch.to_ascii_uppercase()
                } else {
                    ch
                };
                KeyCode::Char(final_ch)
            }
        }
    };

    Some(KeyInput::new(code, mods))
}

impl Focusable for EditorView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let byte_range = self.buffer.utf16_range_to_byte(range_utf16);
        *actual_range = Some(self.buffer.byte_range_to_utf16(byte_range.clone()));
        Some(self.buffer.slice_bytes(byte_range))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let sel = self.buffer.selection();
        let range = self.buffer.byte_range_to_utf16(sel.range());
        Some(UTF16Selection {
            range,
            reversed: sel.head < sel.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .clone()
            .map(|r| self.buffer.byte_range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only accept IME text insertion while actively in Insert mode.
        if self.vim.mode() != VimMode::Insert {
            return;
        }

        let byte_range = range_utf16
            .map(|r| self.buffer.utf16_range_to_byte(r))
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.buffer.selection().range());

        self.buffer.begin_edit_group();
        self.buffer.replace_range(byte_range, text);
        self.vim.record_ime_text(text);
        self.after_edit(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.vim.mode() != VimMode::Insert {
            return;
        }

        let byte_range = range_utf16
            .map(|r| self.buffer.utf16_range_to_byte(r))
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.buffer.selection().range());

        let start = self.buffer.clamp_to_char_boundary(byte_range.start);
        self.buffer.begin_edit_group();
        self.buffer.replace_range(byte_range, new_text);

        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            let end = start + new_text.len();
            self.marked_range = Some(start..end);
            if let Some(rel_utf16) = new_selected_range_utf16 {
                let start_utf16 = self.buffer.byte_to_utf16_offset(start);
                let sel_bytes = self.buffer.utf16_range_to_byte(
                    (start_utf16 + rel_utf16.start)..(start_utf16 + rel_utf16.end),
                );
                self.buffer
                    .set_selection(Selection::new(sel_bytes.start, sel_bytes.end));
            }
        }
        self.after_edit(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.markdown_cache.sync(&self.buffer);
        let (focus_mode, render_markdown) = {
            let e = &cx.global::<AppConfigGlobal>().0.editor;
            (e.focus_dimming, e.render_markdown)
        };
        let visual_range = self.current_visual_reveal_range();
        let markdown = self.markdown_cache.document();
        let focus_range = active_focus_range(&self.buffer, markdown, focus_mode);
        let active_reveal =
            render_markdown.then(|| ActiveReveal::compute(&self.buffer, markdown, visual_range));
        let proof_diagnostics = Self::active_proof_slice(&self.proof_report, cx);
        let layout_ctx = LayoutContext {
            buffer: &self.buffer,
            markdown,
            focus_range: focus_range.as_ref(),
            proof_diagnostics,
            render_markdown,
            active_reveal: active_reveal.as_ref(),
        };
        let byte_offset = self.buffer.utf16_to_byte_offset(range_utf16.start);
        let (x, doc_y, lh) = self
            .layout_cache
            .cursor_position(byte_offset, layout_ctx, window);
        let screen_y =
            f32::from(element_bounds.origin.y) + self.last_top_padding - self.scroll_y + doc_y;
        Some(Bounds::new(
            gpui::point(px(self.last_prose_origin_x + x), px(screen_y)),
            size(px(2.0), px(lh)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let byte_offset = self.window_point_to_byte(point, window, cx);
        Some(self.buffer.byte_to_utf16_offset(byte_offset))
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<AppTheme>().0.clone();
        let (mono_font_family, line_width_px) = {
            let cfg = &cx.global::<AppConfigGlobal>().0;
            (
                cfg.appearance.mono_font_family.clone(),
                cfg.editor.line_width_px,
            )
        };
        let mono: SharedString = mono_font_family.clone().into();
        let active_snapshot = self.vim.overlay_snapshot();
        let overlay = render_transient_overlay(
            active_snapshot.as_ref(),
            self.transient_notice.as_ref(),
            &theme,
            &mono_font_family,
            line_width_px,
        );

        let left_visible = self.left_pane.is_visible();
        let right_visible = self.right_pane.is_visible();
        let left_width = self.left_pane.width_px;
        let right_width = self.right_pane.width_px;

        let mut root = div()
            .relative()
            .size_full()
            .rounded_none()
            .bg(theme_color(theme.surfaces.canvas))
            .text_color(theme_color(theme.text.primary))
            .key_context("Editor")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_quick_switcher))
            // Editor keybinds are suspended while any modal (Quick Switcher, Settings, or Proof
            // Quick-Fix) is open so shortcuts like Cmd+K don't act on the document underneath.
            .when(!self.any_modal_open(), |root| {
                root.on_action(cx.listener(Self::on_save))
                    .on_action(cx.listener(Self::on_export_docx))
                    .on_action(cx.listener(Self::on_undo))
                    .on_action(cx.listener(Self::on_redo))
                    .on_action(cx.listener(Self::on_copy))
                    .on_action(cx.listener(Self::on_cut))
                    .on_action(cx.listener(Self::on_paste))
                    .on_action(cx.listener(Self::on_select_all))
                    .on_action(cx.listener(Self::on_format_bold))
                    .on_action(cx.listener(Self::on_format_italic))
                    .on_action(cx.listener(Self::on_format_strikethrough))
                    .on_action(cx.listener(Self::on_format_highlight))
                    .on_action(cx.listener(Self::on_format_inline_code))
                    .on_action(cx.listener(Self::on_format_inline_math))
                    .on_action(cx.listener(Self::on_format_link))
                    .on_action(cx.listener(Self::on_format_heading_1))
                    .on_action(cx.listener(Self::on_format_heading_2))
                    .on_action(cx.listener(Self::on_format_heading_3))
                    .on_action(cx.listener(Self::on_format_heading_4))
                    .on_action(cx.listener(Self::on_format_heading_5))
                    .on_action(cx.listener(Self::on_format_heading_6))
                    .on_action(cx.listener(Self::on_format_heading_clear))
                    .on_action(cx.listener(Self::on_format_blockquote))
                    .on_action(cx.listener(Self::on_format_bullet_list))
                    .on_action(cx.listener(Self::on_format_task_list))
                    .on_action(cx.listener(Self::on_format_table))
                    .on_action(cx.listener(Self::on_insert_hr))
                    .on_action(cx.listener(Self::on_insert_code_block))
                    .on_action(cx.listener(Self::on_insert_callout))
                    .on_action(cx.listener(Self::on_insert_table))
                    .on_action(cx.listener(Self::on_insert_math_block))
                    .on_action(cx.listener(Self::on_insert_footnote))
            })
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .child(EditorCanvasElement::new(cx.entity()))
            // Invisible top-edge drag region so frameless windows stay movable.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(if left_visible { left_width } else { 0.0 }))
                    .right(px(if right_visible { right_width } else { 0.0 }))
                    .h(px(SPACE_4))
                    .rounded_none()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.start_window_move();
                        cx.stop_propagation();
                    }),
            );

        // Left screen-edge hot zone (only present when Left pane is Hidden).
        if !left_visible {
            root = root.child(
                div()
                    .id("left-edge-hotzone")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(EDGE_HOT_ZONE_PX))
                    .rounded_none()
                    .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                        if *hovered {
                            this.apply_pane_event(
                                PaneSide::Left,
                                PaneEvent::PointerEnteredHotZone,
                                window,
                                cx,
                            );
                        }
                    })),
            );
        }

        // Right screen-edge hot zone (only present when Right pane is Hidden).
        if !right_visible {
            root = root.child(
                div()
                    .id("right-edge-hotzone")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(EDGE_HOT_ZONE_PX))
                    .rounded_none()
                    .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                        if *hovered {
                            this.apply_pane_event(
                                PaneSide::Right,
                                PaneEvent::PointerEnteredHotZone,
                                window,
                                cx,
                            );
                        }
                    })),
            );
        }

        // Left Pane — Library (symmetrical width, inner-edge resize handle, 0px corners).
        if left_visible {
            root = root.child(
                sharp_div()
                    .id("left-side-pane")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(left_width))
                    .bg(theme_color(theme.surfaces.pane))
                    .border_r_1()
                    .border_color(theme_color(theme.borders.default))
                    .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                        // GPUI reports hover as left as soon as a drag begins; engage the drag
                        // lock before forwarding PointerLeftPane so auto-hide is never scheduled.
                        if !*hovered && cx.has_active_drag() {
                            this.set_left_drag_lock(true, window, cx);
                        }
                        let ev = if *hovered {
                            PaneEvent::PointerEnteredPane
                        } else {
                            PaneEvent::PointerLeftPane
                        };
                        this.apply_pane_event(PaneSide::Left, ev, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, window, cx| {
                            this.focus_pane(PaneSide::Left, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .child(self.library_pane.clone())
                    .child(
                        div()
                            .id("left-pane-resize-handle")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right(px(-RESIZE_HANDLE_PX * 0.5))
                            .w(px(RESIZE_HANDLE_PX))
                            .rounded_none()
                            .cursor_col_resize()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, window, cx| {
                                    this.resizing_pane = Some(PaneSide::Left);
                                    this.apply_pane_event(
                                        PaneSide::Left,
                                        PaneEvent::ResizeStart,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                }),
                            ),
                    ),
            );
        }

        // Right Pane — Tools (symmetrical width, inner-edge resize handle, 0px corners).
        if right_visible {
            root = root.child(
                sharp_div()
                    .id("right-side-pane")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(px(right_width))
                    .bg(theme_color(theme.surfaces.pane))
                    .border_l_1()
                    .border_color(theme_color(theme.borders.default))
                    .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                        let ev = if *hovered {
                            PaneEvent::PointerEnteredPane
                        } else {
                            PaneEvent::PointerLeftPane
                        };
                        this.apply_pane_event(PaneSide::Right, ev, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, window, cx| {
                            this.focus_pane(PaneSide::Right, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .child(self.tools_pane.clone())
                    .child(
                        div()
                            .id("right-pane-resize-handle")
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(-RESIZE_HANDLE_PX * 0.5))
                            .w(px(RESIZE_HANDLE_PX))
                            .rounded_none()
                            .cursor_col_resize()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, window, cx| {
                                    this.resizing_pane = Some(PaneSide::Right);
                                    this.apply_pane_event(
                                        PaneSide::Right,
                                        PaneEvent::ResizeStart,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                }),
                            ),
                    ),
            );
        }

        // Non-intrusive external-modification conflict banner (when local edits exist).
        if self.external_conflict.is_some() && active_snapshot.is_none() {
            root = root.child(
                sharp_div()
                    .absolute()
                    .bottom(px(SPACE_4))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        sharp_div()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .bg(theme_color(theme.surfaces.overlay))
                            .border_1()
                            .border_color(theme_color(theme.status.warning))
                            .font_family(mono)
                            .text_size(px(12.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_3))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                sharp_div()
                                    .text_color(theme_color(theme.status.warning))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("File changed externally on disk"),
                            )
                            .child(
                                sharp_div()
                                    .id("conflict-reload")
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .bg(theme_color(theme.surfaces.active))
                                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                    .text_color(theme_color(theme.text.primary))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            match this.reload_active_file_from_disk(cx) {
                                                Ok(()) => this.show_transient_notice(
                                                    TransientNotice::Status(StatusMessage::info(
                                                        "Reloaded from disk",
                                                    )),
                                                    cx,
                                                ),
                                                Err(err) => this.show_transient_notice(
                                                    TransientNotice::Status(StatusMessage::error(
                                                        format!("Reload failed: {err}"),
                                                    )),
                                                    cx,
                                                ),
                                            }
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Reload (:e!)"),
                            )
                            .child(
                                sharp_div()
                                    .id("conflict-keep")
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .bg(theme_color(theme.surfaces.active))
                                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                                    .text_color(theme_color(theme.text.primary))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.flush_save();
                                            this.external_conflict = None;
                                            this.show_transient_notice(
                                                TransientNotice::Status(StatusMessage::info(
                                                    "Kept local edits (written)",
                                                )),
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Keep Local (:w)"),
                            )
                            .child(
                                sharp_div()
                                    .id("conflict-dismiss")
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_1))
                                    .text_color(theme_color(theme.text.muted))
                                    .hover(|s| s.text_color(theme_color(theme.text.primary)))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.external_conflict = None;
                                            cx.notify();
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("×"),
                            ),
                    ),
            );
        } else if let Some(overlay_el) = overlay {
            root = root.child(overlay_el);
        }

        // Inline Hover Proofing Popover (mouse hover or Option/Alt + hover).
        if let Some(popover) = &self.proof_hover_popover {
            let left_inset = if left_visible { left_width } else { 0.0 };
            let right_inset = if right_visible { right_width } else { 0.0 };
            let editor_entity = cx.entity();
            let popover_el = render_proof_hover_popover(
                popover,
                HoverPopoverRenderContext {
                    viewport: window.viewport_size(),
                    left_inset,
                    right_inset,
                    theme: &theme,
                    mono_font: &mono_font_family,
                },
                cx.listener(|this, hovered: &bool, _window, cx| {
                    if let Some(pop) = &mut this.proof_hover_popover {
                        pop.pointer_in_popover = *hovered;
                    }
                    if *hovered {
                        this.proof_hover_hide_task = None;
                    } else {
                        this.schedule_proof_hover_hide(cx);
                    }
                }),
                move |action, window, cx| {
                    editor_entity.update(cx, |this, cx| {
                        this.handle_hover_proof_action(action, window, cx);
                    });
                },
            );
            root = root.child(popover_el);
        }

        // Quick-Switcher modal (`Cmd+P` / `:find`) on top of all panes & editor content.
        if let Some(modal) = &self.quick_switcher {
            root = root.child(modal.clone());
        }

        // Vim `z=` Proof Quick-Fix modal on top of all panes & editor content.
        if let Some(modal) = &self.proof_quick_fix {
            root = root.child(modal.clone());
        }

        // Unified Settings view (`Cmd+,`, macOS menubar Settings…, `:settings`).
        if let Some(modal) = &self.settings_modal {
            root = root.child(modal.clone());
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_threshold_ignores_micro_jitter_on_click() {
        let origin = Point::new(px(100.0), px(200.0));
        assert!(!exceeds_drag_threshold(
            origin,
            Point::new(px(100.0), px(200.0))
        ));
        assert!(!exceeds_drag_threshold(
            origin,
            Point::new(px(102.0), px(202.0))
        ));
        assert!(!exceeds_drag_threshold(
            origin,
            Point::new(px(103.9), px(200.0))
        ));
        assert!(exceeds_drag_threshold(
            origin,
            Point::new(px(104.0), px(200.0))
        ));
        assert!(exceeds_drag_threshold(
            origin,
            Point::new(px(103.0), px(203.0))
        ));
    }

    #[test]
    fn drag_autoscroll_is_zero_in_viewport_interior_and_bounded_at_edges() {
        let lh = 28.0;
        // Viewport: top = 0, height = 800, edge zone = 40px -> interior is [40, 760].
        assert_eq!(
            drag_autoscroll_velocity_px_per_sec(400.0, 0.0, 800.0, lh),
            0.0
        );
        assert_eq!(
            drag_autoscroll_velocity_px_per_sec(40.0, 0.0, 800.0, lh),
            0.0
        );
        assert_eq!(
            drag_autoscroll_velocity_px_per_sec(760.0, 0.0, 800.0, lh),
            0.0
        );

        // Linearly ramps inside top/bottom edge zones up to 30 lines/s at the viewport border.
        let top_mid = drag_autoscroll_velocity_px_per_sec(20.0, 0.0, 800.0, lh);
        let top_edge = drag_autoscroll_velocity_px_per_sec(0.0, 0.0, 800.0, lh);
        assert!(top_mid < 0.0 && top_edge < top_mid);
        assert!((top_edge + DRAG_AUTOSCROLL_EDGE_LINES_PER_SEC * lh).abs() < 0.01);

        let bottom_mid = drag_autoscroll_velocity_px_per_sec(780.0, 0.0, 800.0, lh);
        let bottom_edge = drag_autoscroll_velocity_px_per_sec(800.0, 0.0, 800.0, lh);
        assert!(bottom_mid > 0.0 && bottom_edge > bottom_mid);
        assert!((bottom_edge - DRAG_AUTOSCROLL_EDGE_LINES_PER_SEC * lh).abs() < 0.01);

        // Strictly capped at 50 lines/s even far outside the window.
        let far_bottom = drag_autoscroll_velocity_px_per_sec(2000.0, 0.0, 800.0, lh);
        let far_top = drag_autoscroll_velocity_px_per_sec(-2000.0, 0.0, 800.0, lh);
        assert!((far_bottom - DRAG_AUTOSCROLL_MAX_LINES_PER_SEC * lh).abs() < 0.01);
        assert!((far_top + DRAG_AUTOSCROLL_MAX_LINES_PER_SEC * lh).abs() < 0.01);
    }
}
