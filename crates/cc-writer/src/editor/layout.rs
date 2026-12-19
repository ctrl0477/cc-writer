//! Viewport-scoped per-paragraph soft-wrap layout cache with styled raw Markdown
//! runs, scaled outdented headings, and sentence/paragraph Focus Dimming.
//!
//! Only paragraphs intersecting the visible viewport (plus a small overscan
//! buffer) and the cursor's active paragraph are shaped via GPUI's `TextSystem`.
//! Buffer mutations splice only the modified line range in O(1) using
//! `TextBuffer::line_edits_since`, and per-line style/focus fingerprints ensure
//! only lines whose style or focus state actually changed are re-shaped.

use crate::editor::images::{
    DecodedImage, ImageDecodeRequest, ImagePreviewStore, ImageRoots, ImageStatus,
};
use crate::ui::{ResolvedFontFamily, SPACE_1, SPACE_2, SPACE_3, SPACE_4, theme_color};
use ccw_core::buffer::TextBuffer;
use ccw_core::markdown::{
    ActiveReveal, CalloutKind, LineKind, LinkKind, MarkdownDocument, OffsetSegment, ProjectedLink,
    RenderedLineContent, StyleFlags, StyledRun, TableAlignment, TableBlock,
    find_task_checkbox_in_line, map_display_to_raw, map_raw_range_to_display,
    project_rendered_line,
};
use ccw_core::proof::{DiagnosticSeverity, ProofDiagnostic};
use ccw_core::theme::{RgbaColor, Theme};
use ccw_core::vault::percent_decode_path;
use gpui::{
    Font, FontFeatures, FontStyle, FontWeight, Hsla, RenderImage, ShapedLine, SharedString,
    StrikethroughStyle, TextRun, UnderlineStyle, Window, WrappedLine, px,
};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

/// Layout, typography, and theme parameters governing paragraph shaping.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutMetrics {
    pub wrap_width_px: f32,
    pub max_outdent_px: f32,
    pub font_size_px: f32,
    pub line_height_ratio: f32,
    pub line_height_px: f32,
    pub heading_scale: f32,
    pub font_family: ResolvedFontFamily,
    pub mono_font_family: ResolvedFontFamily,
    pub theme: Theme,
}

impl Default for LayoutMetrics {
    fn default() -> Self {
        Self {
            wrap_width_px: 720.0,
            max_outdent_px: 120.0,
            font_size_px: 16.0,
            line_height_ratio: 1.65,
            line_height_px: 26.0,
            heading_scale: 1.15,
            font_family: ResolvedFontFamily::default(),
            mono_font_family: ResolvedFontFamily::default(),
            theme: Theme::one_dark(),
        }
    }
}

/// Borrowed document, parsed Markdown, optional Focus Dimming range,
/// active Harper proof diagnostics, and Rendered Mode reveal state passed to [`ParagraphLayoutCache`].
#[derive(Clone, Copy)]
pub struct LayoutContext<'a> {
    pub buffer: &'a TextBuffer,
    pub markdown: &'a MarkdownDocument,
    pub focus_range: Option<&'a Range<usize>>,
    pub proof_diagnostics: &'a [ProofDiagnostic],
    pub render_markdown: bool,
    pub active_reveal: Option<&'a ActiveReveal>,
}

impl LayoutContext<'_> {
    /// Returns `true` when `line_idx` should render in Rendered Preview mode rather than raw Markdown.
    #[inline]
    pub fn is_line_rendered(&self, line_idx: usize) -> bool {
        self.render_markdown && !self.active_reveal.is_some_and(|r| r.is_line_raw(line_idx))
    }
}

/// Geometry of a drawn 0px task list checkbox in rendered mode (relative to `prose_origin_x`, paragraph top).
#[derive(Debug, Clone, Copy)]
pub struct RenderedCheckboxGeometry {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub doc_check_byte: usize,
    pub checked: bool,
}

/// Shaped cell inside a Zed-style rendered GFM table.
#[derive(Clone)]
pub struct RenderedTableCellLayout {
    pub x: f32,
    pub width: f32,
    pub text_x: f32,
    pub text_width: f32,
    pub alignment: TableAlignment,
    pub raw_range: Range<usize>,
    pub links: Vec<ProjectedLink>,
    pub shaped: Option<WrappedLine>,
}

/// Shaped row inside a Zed-style rendered GFM table.
#[derive(Clone)]
pub struct RenderedTableRowLayout {
    pub line_idx: usize,
    pub is_header: bool,
    pub y: f32,
    pub height: f32,
    pub cells: Vec<RenderedTableCellLayout>,
}

/// Complete shaped geometry of a Zed-style rendered GFM table owned by `table.line_range.start`.
#[derive(Clone)]
pub struct RenderedTableLayout {
    pub width: f32,
    pub top_margin: f32,
    pub total_height: f32,
    pub line_height_px: f32,
    pub col_widths: Vec<f32>,
    pub rows: Vec<RenderedTableRowLayout>,
    pub dimmed: bool,
}

/// Tallest preview drawn inside a standalone image card; taller images are scaled down.
pub const IMAGE_PREVIEW_MAX_HEIGHT_PX: f32 = 480.0;
/// Caption row (badge, alt text, path) under a previewed image.
pub const IMAGE_CAPTION_ROW_PX: f32 = 28.0;
/// Card height for text-only states (missing, remote, unreadable images).
pub const IMAGE_TEXT_CARD_PX: f32 = 44.0;

/// Displayed size of a `nat_w` x `nat_h` picture inside a card `avail_w` px wide: scaled down
/// (never up) to fit the column width and [`IMAGE_PREVIEW_MAX_HEIGHT_PX`].
fn fit_image_preview(nat_w: u32, nat_h: u32, avail_w: f32) -> (f32, f32) {
    let nat_w = nat_w.max(1) as f32;
    let nat_h = nat_h.max(1) as f32;
    let scale = (avail_w / nat_w)
        .min(IMAGE_PREVIEW_MAX_HEIGHT_PX / nat_h)
        .min(1.0);
    (
        (nat_w * scale).round().max(1.0),
        (nat_h * scale).round().max(1.0),
    )
}

/// Card frame height around a picture `picture_h` px tall, with its caption row.
fn image_card_height(picture_h: f32) -> f32 {
    SPACE_2 + picture_h + SPACE_1 + IMAGE_CAPTION_ROW_PX + SPACE_1
}

/// Semantic color for the image card badge.
#[derive(Clone, Copy)]
enum ImageBadgeTone {
    Accent,
    Warning,
}

/// Decoded picture and its display size inside a standalone image card.
#[derive(Clone)]
pub struct ImagePreviewLayout {
    pub image: Arc<RenderImage>,
    /// Displayed width in px (already scaled to fit the prose column).
    pub width: f32,
    /// Displayed height in px (already scaled to fit the preview height cap).
    pub height: f32,
}

/// Boxed payload for a standalone image card (`![alt](url)`).
#[derive(Clone)]
pub struct RenderedImageCard {
    pub badge: ShapedLine,
    pub title: ShapedLine,
    pub subtitle: ShapedLine,
    pub url: String,
    /// Resolved file on disk when the image exists (Cmd+Click opens it).
    pub local_path: Option<PathBuf>,
    /// Decoded preview; `None` for missing, remote, or unreadable images.
    pub preview: Option<ImagePreviewLayout>,
    /// Card frame height in px (the paragraph adds 4px of margin above and below).
    pub card_h: f32,
}

/// Visual representation of a logical line when cached in [`ParagraphEntry`].
#[derive(Clone, Default)]
pub enum RenderedVisual {
    /// Standard raw or rendered text line (`ParagraphEntry::shaped`).
    #[default]
    Text,
    /// Zero-height collapsed line (frontmatter tail, table non-anchor rows, setext underline).
    Collapsed,
    /// Full-width horizontal rule (`---`, `***`, `___`) hiding raw syntax characters.
    HorizontalRule,
    /// Opening fenced code block header bar (optional subtle language label).
    CodeFenceOpen { label: Option<ShapedLine> },
    /// Closing fenced code block compact bottom frame cap.
    CodeFenceClose,
    /// Opening display math `$$` compact top frame cap.
    MathFenceOpen,
    /// Closing display math `$$` compact bottom frame cap.
    MathFenceClose,
    /// Rendered GFM Alert / Callout header bar.
    CalloutHeader {
        kind: CalloutKind,
        label: ShapedLine,
    },
    /// Standalone 0px framed image card (`![alt](url)`).
    ImageCard(Box<RenderedImageCard>),
    /// Compact collapsed YAML frontmatter header bar.
    FrontmatterBar { label: ShapedLine },
    /// Full Zed-style rendered GFM table.
    Table(RenderedTableLayout),
}

/// High-level result of clicking the editor canvas (handles rendered checkboxes, links, tables, and prose).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasClickAction {
    /// Toggle a rendered task list checkbox at `doc_check_byte` (` ` <-> `x`).
    ToggleCheckbox { doc_check_byte: usize },
    /// Open a link destination URL via `Cmd+Click`.
    OpenLink { url: String },
    /// Open a resolved local image file in the system default app via `Cmd+Click`.
    OpenLocalFile { path: PathBuf },
    /// Open a WikiLink note target inside the active vault via `Cmd+Click`.
    OpenWikiLink { target: String },
    /// Jump to a footnote definition `[^label]:` via `Cmd+Click`.
    JumpToFootnote { label: String },
    /// Place/move the editor cursor to `byte_offset`.
    MoveCursor { byte_offset: usize },
}

/// Line-local Harper underline span (byte offsets relative to line start).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct LocalProofSpan {
    start: usize,
    end: usize,
    severity: DiagnosticSeverity,
}

/// How Focus Dimming affects a single logical line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineFocus {
    /// Focus dimming is Off, or this entire line is inside the focused range.
    Full,
    /// Entire line lies outside the focused range.
    Dimmed,
    /// Only the local byte range `start..end` within this line is focused.
    Partial(Range<usize>),
}

/// Cached layout state for a single logical line (paragraph).
pub struct ParagraphEntry {
    /// Current total height in pixels (exact when `shaped_initialized`, fast estimate otherwise).
    pub height_px: f32,
    /// Per-visual-row line height for this paragraph (scaled for headings).
    pub line_height_px: f32,
    /// Horizontal outdent into the left margin in pixels (for raw ATX `#` markers).
    pub outdent_px: f32,
    /// Horizontal indent inside `prose_origin_x` (for rendered blockquotes, code bodies, checkboxes).
    pub indent_px: f32,
    /// Fingerprint of the `LineMeta` used when cached.
    pub style_fingerprint: u64,
    /// Focus state used when cached.
    pub line_focus: LineFocus,
    /// Fingerprint of Harper inline underline spans on this line.
    pub proof_fingerprint: u64,
    /// Fingerprint of rendered GFM table (non-zero only for rendered table anchor lines).
    pub table_fingerprint: u64,
    /// Whether this entry was shaped in Rendered Preview mode (`true`) or Raw mode (`false`).
    pub is_rendered: bool,
    /// Whether this entry has been explicitly shaped (distinguishes cached empty/collapsed lines from unshaped estimates).
    pub shaped_initialized: bool,
    /// Rendered visual variant for this line.
    pub rendered_visual: RenderedVisual,
    /// Drawn 0px task checkbox geometry when this line is a rendered task item.
    pub checkbox: Option<RenderedCheckboxGeometry>,
    /// Bidirectional raw <-> display byte segments (populated only for rendered text lines).
    pub offset_segments: Vec<OffsetSegment>,
    /// Projected clickable links in display coordinates (populated only for rendered text lines).
    pub projected_links: Vec<ProjectedLink>,
    /// Cached shaped soft-wrapped line (only populated for visible / queried text paragraphs).
    pub shaped: Option<WrappedLine>,
}

/// Exact document-space geometry of the character cell at a cursor byte offset.
#[derive(Debug, Clone)]
pub struct CursorCellGeometry {
    pub x: f32,
    pub doc_y: f32,
    pub width: f32,
    pub height: f32,
    pub font_size_px: f32,
    pub glyph: Option<String>,
    pub uses_mono: bool,
}

/// Cached geometry & shaped paragraphs across the entire document.
pub struct ParagraphLayoutCache {
    buffer_doc_id: u64,
    buffer_revision: u64,
    metrics: LayoutMetrics,
    metrics_initialized: bool,
    entries: Vec<ParagraphEntry>,
    /// Cumulative Y offset of each paragraph (`len == entries.len() + 1`).
    prefix_y: Vec<f32>,
    /// Decoded image previews shared by all standalone image cards.
    images: ImagePreviewStore,
}

impl Default for ParagraphLayoutCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ParagraphLayoutCache {
    pub fn new() -> Self {
        Self {
            buffer_doc_id: 0,
            buffer_revision: u64::MAX,
            metrics: LayoutMetrics::default(),
            metrics_initialized: false,
            entries: Vec::new(),
            prefix_y: vec![0.0],
            images: ImagePreviewStore::default(),
        }
    }

    /// Reset paragraph layout for a newly opened or reloaded document while retiring all cached
    /// decoded images so the canvas releases their GPU texture atlas tiles on the next frame.
    pub fn reset_for_document(&mut self) {
        self.buffer_doc_id = 0;
        self.buffer_revision = u64::MAX;
        self.metrics_initialized = false;
        self.entries.clear();
        self.prefix_y.clear();
        self.prefix_y.push(0.0);
        self.images.clear();
    }

    /// Set the folders used to resolve relative image paths. Image cards are reshaped when they change.
    pub fn set_image_roots(&mut self, roots: ImageRoots) {
        if self.images.set_roots(roots) {
            self.invalidate_image_previews();
        }
    }

    /// Mark every standalone image card for reshaping so files added or edited on disk are picked up.
    /// Returns `true` if at least one image card was invalidated.
    pub fn invalidate_image_previews(&mut self) -> bool {
        let mut any = false;
        for entry in &mut self.entries {
            if matches!(entry.rendered_visual, RenderedVisual::ImageCard(_)) {
                entry.shaped_initialized = false;
                any = true;
            }
        }
        any
    }

    /// Drain decoded images that were evicted or replaced, so the canvas can release their GPU tiles.
    pub fn take_retired_images(&mut self) -> Vec<Arc<RenderImage>> {
        self.images.take_retired()
    }

    /// Drain image files queued for decoding by shaping; decode them off the render path.
    pub fn take_image_decode_requests(&mut self) -> Vec<ImageDecodeRequest> {
        self.images.take_decode_requests()
    }

    /// Accept a background decode result. Returns `true` when image cards were marked for
    /// reshaping and the editor should repaint.
    pub fn finish_image_decode(
        &mut self,
        request: ImageDecodeRequest,
        decoded: Option<DecodedImage>,
    ) -> bool {
        self.images.finish_decode(request, decoded) && self.invalidate_image_previews()
    }

    /// Keep decoded previews within the cache limit. When more pictures are cached than allowed,
    /// image cards outside `keep_lines` (and other than `keep_line`) drop their preview (their
    /// height is kept, so nothing moves, and they reshape when scrolled back into view) and the
    /// least recently used pictures that no card holds any more are evicted.
    pub fn trim_image_previews(&mut self, keep_lines: Range<usize>, keep_line: usize) {
        if !self.images.over_capacity() {
            return;
        }
        for (idx, entry) in self.entries.iter_mut().enumerate() {
            if keep_lines.contains(&idx) || idx == keep_line {
                continue;
            }
            if let RenderedVisual::ImageCard(card) = &mut entry.rendered_visual
                && card.preview.take().is_some()
            {
                entry.shaped_initialized = false;
            }
        }
        self.images.evict_unreferenced();
    }

    pub fn line_height_px(&self) -> f32 {
        self.metrics.line_height_px
    }

    pub fn total_height_px(&self) -> f32 {
        self.prefix_y.last().copied().unwrap_or(0.0)
    }

    pub fn line_top_y(&self, line_idx: usize) -> f32 {
        self.prefix_y
            .get(line_idx)
            .copied()
            .unwrap_or_else(|| self.total_height_px())
    }

    /// Return the logical line index covering `doc_y`, or `None` if outside `[0, total_height_px)`.
    pub fn line_at_doc_y(&self, doc_y: f32) -> Option<usize> {
        if self.entries.is_empty() || doc_y < 0.0 || doc_y >= self.total_height_px() {
            return None;
        }
        let idx = self
            .prefix_y
            .partition_point(|&y| y <= doc_y)
            .saturating_sub(1)
            .min(self.entries.len().saturating_sub(1));
        Some(idx)
    }

    pub fn entry(&self, line_idx: usize) -> Option<&ParagraphEntry> {
        self.entries.get(line_idx)
    }

    /// Compute `(font_size_px, line_height_px)` for a logical line given its [`LineKind`].
    pub fn line_font_and_height(&self, kind: LineKind) -> (f32, f32) {
        let base_fs = self.metrics.font_size_px;
        let scale = self.metrics.heading_scale.clamp(1.0, 2.0);
        let font_size = match kind.heading_level() {
            Some(1) => (base_fs * scale.powi(3)).round(),
            Some(2) => (base_fs * scale.powi(2)).round(),
            Some(3) => (base_fs * scale).round(),
            Some(4) => (base_fs * (1.0 + (scale - 1.0) * 0.5)).round(),
            _ => base_fs,
        };
        let line_height = (font_size * self.metrics.line_height_ratio)
            .round()
            .max(14.0);
        (font_size, line_height)
    }

    /// Synchronize the cache with the current buffer revision, Markdown parse, and layout metrics.
    /// Returns `true` if a full reset occurred (width/font/theme changed).
    pub fn sync(
        &mut self,
        buffer: &TextBuffer,
        markdown: &MarkdownDocument,
        mut metrics: LayoutMetrics,
    ) -> bool {
        metrics.wrap_width_px = metrics.wrap_width_px.max(120.0);
        metrics.max_outdent_px = metrics.max_outdent_px.max(0.0);

        let metrics_changed = !self.metrics_initialized
            || (self.metrics.wrap_width_px - metrics.wrap_width_px).abs() > 0.5
            || (self.metrics.max_outdent_px - metrics.max_outdent_px).abs() > 0.5
            || (self.metrics.font_size_px - metrics.font_size_px).abs() > 0.05
            || (self.metrics.line_height_ratio - metrics.line_height_ratio).abs() > 0.005
            || (self.metrics.heading_scale - metrics.heading_scale).abs() > 0.005
            || self.metrics.font_family != metrics.font_family
            || self.metrics.mono_font_family != metrics.mono_font_family
            || self.metrics.theme != metrics.theme;

        let doc_changed = self.buffer_doc_id != buffer.doc_id();

        if metrics_changed || doc_changed || self.entries.is_empty() {
            self.metrics = metrics;
            self.metrics_initialized = true;
            self.rebuild_estimates(buffer, markdown);
            self.buffer_doc_id = buffer.doc_id();
            self.buffer_revision = buffer.revision();
            return true;
        }

        if self.buffer_revision == buffer.revision() && self.entries.len() == buffer.len_lines() {
            return false;
        }

        if let Some(edits) = buffer.line_edits_since(self.buffer_revision) {
            for edit in edits {
                let start = edit.start_line.min(self.entries.len());
                let old_end = (start + edit.old_line_count).min(self.entries.len());
                let replacements: Vec<ParagraphEntry> = (0..edit.new_line_count)
                    .map(|offset| {
                        let line_idx = start + offset;
                        self.make_estimated_entry(buffer, markdown, line_idx)
                    })
                    .collect();
                self.entries.splice(start..old_end, replacements);
            }
            if self.entries.len() != buffer.len_lines() {
                self.rebuild_estimates(buffer, markdown);
            } else {
                self.rebuild_prefix_y();
            }
        } else {
            self.rebuild_estimates(buffer, markdown);
        }

        self.buffer_doc_id = buffer.doc_id();
        self.buffer_revision = buffer.revision();
        false
    }

    fn make_estimated_entry(
        &self,
        buffer: &TextBuffer,
        markdown: &MarkdownDocument,
        line_idx: usize,
    ) -> ParagraphEntry {
        let meta = markdown.line_meta(line_idx);
        let (font_size, line_height) = self.line_font_and_height(meta.kind);
        let height_px = self.estimate_line_height(buffer, line_idx, font_size, line_height);
        ParagraphEntry {
            height_px,
            line_height_px: line_height,
            outdent_px: 0.0,
            indent_px: 0.0,
            style_fingerprint: 0,
            line_focus: LineFocus::Full,
            proof_fingerprint: 0,
            table_fingerprint: 0,
            is_rendered: false,
            shaped_initialized: false,
            rendered_visual: RenderedVisual::Text,
            checkbox: None,
            offset_segments: Vec::new(),
            projected_links: Vec::new(),
            shaped: None,
        }
    }

    fn estimate_line_height(
        &self,
        buffer: &TextBuffer,
        line_idx: usize,
        font_size_px: f32,
        line_height_px: f32,
    ) -> f32 {
        let range = buffer.line_content_byte_range(line_idx);
        let byte_len = range.end.saturating_sub(range.start);
        if byte_len == 0 {
            return line_height_px;
        }
        let approx_char_width = (font_size_px * 0.58).max(4.0);
        let chars_per_line = (self.metrics.wrap_width_px / approx_char_width)
            .floor()
            .max(8.0) as usize;
        let est_rows = (byte_len / chars_per_line) + 1;
        est_rows as f32 * line_height_px
    }

    fn rebuild_estimates(&mut self, buffer: &TextBuffer, markdown: &MarkdownDocument) {
        let count = buffer.len_lines().max(1);
        self.entries.clear();
        self.entries.reserve(count);
        for line_idx in 0..count {
            self.entries
                .push(self.make_estimated_entry(buffer, markdown, line_idx));
        }
        self.rebuild_prefix_y();
    }

    fn rebuild_prefix_y(&mut self) {
        self.prefix_y.clear();
        self.prefix_y.reserve(self.entries.len() + 1);
        let mut y = 0.0f32;
        self.prefix_y.push(0.0);
        for entry in &self.entries {
            y += entry.height_px;
            self.prefix_y.push(y);
        }
    }

    /// Return the O(log N) range of logical lines intersecting `[visible_top - overscan, visible_bottom + overscan]`.
    pub fn visible_line_range(
        &self,
        visible_top: f32,
        visible_bottom: f32,
        overscan_px: f32,
    ) -> Range<usize> {
        if self.entries.is_empty() {
            return 0..0;
        }
        let min_y = (visible_top - overscan_px).max(0.0);
        let max_y = (visible_bottom + overscan_px).max(min_y);

        let start = self
            .prefix_y
            .partition_point(|&y| y <= min_y)
            .saturating_sub(1)
            .min(self.entries.len().saturating_sub(1));

        let end = self
            .prefix_y
            .partition_point(|&y| y <= max_y)
            .min(self.entries.len());

        start..end.max(start + 1).min(self.entries.len())
    }

    /// Compute the [`LineFocus`] state for `line_idx` given an optional active document focus range.
    pub fn compute_line_focus(
        buffer: &TextBuffer,
        line_idx: usize,
        focus_range: Option<&Range<usize>>,
    ) -> LineFocus {
        let Some(focus) = focus_range else {
            return LineFocus::Full;
        };
        let content = buffer.line_content_byte_range(line_idx);
        if content.is_empty() {
            return LineFocus::Full;
        }
        if focus.start <= content.start && focus.end >= content.end {
            LineFocus::Full
        } else if focus.end <= content.start || focus.start >= content.end {
            LineFocus::Dimmed
        } else {
            let local_start = focus.start.saturating_sub(content.start);
            let local_end = focus.end.min(content.end).saturating_sub(content.start);
            if local_start < local_end {
                LineFocus::Partial(local_start..local_end)
            } else {
                LineFocus::Dimmed
            }
        }
    }

    /// Ensure `line_idx` is shaped and cached with up-to-date Markdown, Focus Dimming,
    /// Harper proofing, and Rendered Mode visuals.
    /// Returns the height delta (`new - old`) so callers can compensate scroll position
    /// if an offscreen line above the viewport changes height.
    pub fn ensure_shaped(
        &mut self,
        line_idx: usize,
        ctx: LayoutContext<'_>,
        window: &Window,
    ) -> f32 {
        if line_idx >= self.entries.len() {
            return 0.0;
        }

        let meta = ctx.markdown.line_meta(line_idx);
        let want_rendered = ctx.is_line_rendered(line_idx);
        let rendered_table_block = if want_rendered {
            ctx.markdown
                .table_at_line(line_idx)
                .filter(|t| t.line_range.start == line_idx)
        } else {
            None
        };
        let want_table_fp = rendered_table_block.map(|t| t.fingerprint).unwrap_or(0);

        let desired_focus = if let Some(tbl) = rendered_table_block {
            Self::compute_block_focus(ctx.buffer, tbl.line_range.clone(), ctx.focus_range)
        } else {
            Self::compute_line_focus(ctx.buffer, line_idx, ctx.focus_range)
        };
        let local_proof_spans =
            collect_local_proof_spans(ctx.buffer, line_idx, ctx.proof_diagnostics);
        let proof_fp = fingerprint_proof_spans(&local_proof_spans);

        {
            let entry = &self.entries[line_idx];
            if entry.shaped_initialized
                && entry.is_rendered == want_rendered
                && entry.style_fingerprint == meta.fingerprint
                && entry.line_focus == desired_focus
                && entry.proof_fingerprint == proof_fp
                && entry.table_fingerprint == want_table_fp
            {
                return 0.0;
            }
        }

        let old_height = self.entries[line_idx].height_px;
        let (font_size, line_height) = self.line_font_and_height(meta.kind);
        let dimmed = matches!(desired_focus, LineFocus::Dimmed);

        let mut new_height = line_height;
        let mut outdent_px = 0.0f32;
        let mut indent_px = 0.0f32;
        let mut rendered_visual = RenderedVisual::Text;
        let mut checkbox: Option<RenderedCheckboxGeometry> = None;
        let mut offset_segments: Vec<OffsetSegment> = Vec::new();
        let mut projected_links: Vec<ProjectedLink> = Vec::new();
        let mut shaped: Option<WrappedLine> = None;

        if let Some(table) = rendered_table_block {
            let table_layout = self.shape_rendered_table(table, dimmed, window);
            new_height = table_layout.total_height;
            rendered_visual = RenderedVisual::Table(table_layout);
        } else if want_rendered {
            let line_text = ctx.buffer.line_text(line_idx);
            match project_rendered_line(&line_text, line_idx, ctx.markdown) {
                RenderedLineContent::Collapsed => {
                    new_height = 0.0;
                    rendered_visual = RenderedVisual::Collapsed;
                }
                RenderedLineContent::HorizontalRule => {
                    new_height = line_height;
                    rendered_visual = RenderedVisual::HorizontalRule;
                }
                RenderedLineContent::CodeFenceOpen { language } => {
                    let label = language.map(|lang| {
                        let color = if dimmed {
                            theme_color(self.metrics.theme.text.dimmed_focus)
                        } else {
                            theme_color(self.metrics.theme.text.muted)
                        };
                        let run = TextRun {
                            len: lang.len(),
                            font: Font {
                                family: self.metrics.mono_font_family.regular.clone().into(),
                                features: FontFeatures::default(),
                                fallbacks: None,
                                weight: FontWeight::MEDIUM,
                                style: FontStyle::Normal,
                            },
                            color,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        window
                            .text_system()
                            .shape_line(lang.into(), px(11.0), &[run], None)
                    });
                    new_height = if label.is_some() { 24.0 } else { 8.0 };
                    rendered_visual = RenderedVisual::CodeFenceOpen { label };
                }
                RenderedLineContent::CodeFenceClose => {
                    new_height = 8.0;
                    rendered_visual = RenderedVisual::CodeFenceClose;
                }
                RenderedLineContent::MathFenceOpen => {
                    new_height = 8.0;
                    rendered_visual = RenderedVisual::MathFenceOpen;
                }
                RenderedLineContent::MathFenceClose => {
                    new_height = 8.0;
                    rendered_visual = RenderedVisual::MathFenceClose;
                }
                RenderedLineContent::CalloutHeader { kind, title, .. } => {
                    let accent = if dimmed {
                        theme_color(self.metrics.theme.text.dimmed_focus)
                    } else {
                        theme_color(callout_accent_token(&self.metrics.theme, kind))
                    };
                    let header_text = format!("{}  {}", kind.glyph(), title);
                    let run = TextRun {
                        len: header_text.len(),
                        font: Font {
                            family: self.metrics.font_family.bold.clone().into(),
                            features: FontFeatures::default(),
                            fallbacks: None,
                            weight: FontWeight::BOLD,
                            style: FontStyle::Normal,
                        },
                        color: accent,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let label = window.text_system().shape_line(
                        header_text.into(),
                        px((self.metrics.font_size_px - 2.0).max(12.0)),
                        &[run],
                        None,
                    );
                    new_height = 28.0;
                    rendered_visual = RenderedVisual::CalloutHeader { kind, label };
                }
                RenderedLineContent::ImageBlock { alt, url } => {
                    let file_name = url
                        .rsplit('/')
                        .next()
                        .map(percent_decode_path)
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "Image".to_string());
                    let title_text = if alt.trim().is_empty() {
                        file_name
                    } else {
                        alt
                    };
                    let status = self.images.status(&url);
                    let avail_w = (self.metrics.wrap_width_px - SPACE_3 * 2.0).max(60.0);
                    // Height reserved for a picture that is still being decoded, when known.
                    let mut reserved_h: Option<f32> = None;
                    let (badge_text, badge_color_token, subtitle_text, local_path, preview) =
                        match status {
                            ImageStatus::Ready { decoded, path } => {
                                let (width, height) =
                                    fit_image_preview(decoded.width, decoded.height, avail_w);
                                let preview = ImagePreviewLayout {
                                    image: decoded.image,
                                    width,
                                    height,
                                };
                                (
                                    "IMG",
                                    ImageBadgeTone::Accent,
                                    url.clone(),
                                    Some(path),
                                    Some(preview),
                                )
                            }
                            ImageStatus::Loading { path, size } => {
                                reserved_h = size.map(|(w, h)| fit_image_preview(w, h, avail_w).1);
                                (
                                    "IMG",
                                    ImageBadgeTone::Accent,
                                    format!("Loading: {url}"),
                                    Some(path),
                                    None,
                                )
                            }
                            ImageStatus::Remote => {
                                ("WEB", ImageBadgeTone::Accent, url.clone(), None, None)
                            }
                            ImageStatus::Missing => (
                                "MISSING",
                                ImageBadgeTone::Warning,
                                format!("Not found: {url}"),
                                None,
                                None,
                            ),
                            ImageStatus::Unreadable { path } => (
                                "IMG",
                                ImageBadgeTone::Warning,
                                format!("Can't preview: {url}"),
                                Some(path),
                                None,
                            ),
                        };
                    let card_h = match (&preview, reserved_h) {
                        (Some(p), _) => image_card_height(p.height),
                        (None, Some(h)) => image_card_height(h),
                        (None, None) => IMAGE_TEXT_CARD_PX,
                    };
                    let badge_color = match badge_color_token {
                        ImageBadgeTone::Accent if dimmed => {
                            theme_color(self.metrics.theme.text.dimmed_focus)
                        }
                        ImageBadgeTone::Accent => theme_color(self.metrics.theme.text.accent),
                        ImageBadgeTone::Warning if dimmed => {
                            theme_color(self.metrics.theme.text.dimmed_focus)
                        }
                        ImageBadgeTone::Warning => theme_color(self.metrics.theme.status.warning),
                    };
                    let title_color = if dimmed {
                        theme_color(self.metrics.theme.text.dimmed_focus)
                    } else {
                        theme_color(self.metrics.theme.text.primary)
                    };
                    let sub_color = if dimmed {
                        theme_color(self.metrics.theme.text.dimmed_focus)
                    } else {
                        theme_color(self.metrics.theme.text.muted)
                    };
                    let badge_run = TextRun {
                        len: badge_text.len(),
                        font: Font {
                            family: self.metrics.mono_font_family.bold.clone().into(),
                            features: FontFeatures::default(),
                            fallbacks: None,
                            weight: FontWeight::BOLD,
                            style: FontStyle::Normal,
                        },
                        color: badge_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let title_run = TextRun {
                        len: title_text.len(),
                        font: Font {
                            family: self.metrics.font_family.bold.clone().into(),
                            features: FontFeatures::default(),
                            fallbacks: None,
                            weight: FontWeight::MEDIUM,
                            style: FontStyle::Normal,
                        },
                        color: title_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let sub_run = TextRun {
                        len: subtitle_text.len(),
                        font: Font {
                            family: self.metrics.mono_font_family.regular.clone().into(),
                            features: FontFeatures::default(),
                            fallbacks: None,
                            weight: FontWeight::NORMAL,
                            style: FontStyle::Normal,
                        },
                        color: sub_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let badge = window.text_system().shape_line(
                        badge_text.into(),
                        px(11.0),
                        &[badge_run],
                        None,
                    );
                    let title = window.text_system().shape_line(
                        title_text.into(),
                        px((self.metrics.font_size_px - 1.0).max(12.0)),
                        &[title_run],
                        None,
                    );
                    let subtitle = window.text_system().shape_line(
                        subtitle_text.into(),
                        px(11.0),
                        &[sub_run],
                        None,
                    );
                    new_height = card_h + SPACE_2;
                    rendered_visual = RenderedVisual::ImageCard(Box::new(RenderedImageCard {
                        badge,
                        title,
                        subtitle,
                        url,
                        local_path,
                        preview,
                        card_h,
                    }));
                }
                RenderedLineContent::FrontmatterCollapsed { summary } => {
                    let color = if dimmed {
                        theme_color(self.metrics.theme.text.dimmed_focus)
                    } else {
                        theme_color(self.metrics.theme.markdown.frontmatter)
                    };
                    let run = TextRun {
                        len: summary.len(),
                        font: Font {
                            family: self.metrics.mono_font_family.regular.clone().into(),
                            features: FontFeatures::default(),
                            fallbacks: None,
                            weight: FontWeight::NORMAL,
                            style: FontStyle::Normal,
                        },
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let label =
                        window
                            .text_system()
                            .shape_line(summary.into(), px(12.0), &[run], None);
                    new_height = 28.0;
                    rendered_visual = RenderedVisual::FrontmatterBar { label };
                }
                RenderedLineContent::Text {
                    display_text,
                    runs,
                    segments,
                    blockquote_depth,
                    checkbox: cb_info,
                    links,
                } => {
                    let bq_indent = (blockquote_depth.min(4) as f32) * SPACE_4;
                    let block_indent = if meta.kind == LineKind::CodeBlockBody
                        || meta.kind == LineKind::MathBlockBody
                    {
                        SPACE_3
                    } else if meta.kind == LineKind::DefinitionDesc {
                        SPACE_4
                    } else if meta.kind == LineKind::FootnoteDefinition {
                        SPACE_2
                    } else {
                        0.0
                    };
                    if let Some(cb) = cb_info {
                        let indent_base = (cb.indent_cols as f32) * (font_size * 0.55);
                        let raw_size = (font_size * 0.78).round().clamp(12.0, 18.0);
                        let box_size = (raw_size / 2.0).round() * 2.0;
                        let box_x = bq_indent + indent_base;
                        let box_y = ((line_height - box_size) * 0.5).round().max(0.0);
                        checkbox = Some(RenderedCheckboxGeometry {
                            x: box_x,
                            y: box_y,
                            size: box_size,
                            doc_check_byte: cb.doc_check_byte,
                            checked: cb.checked,
                        });
                        indent_px = box_x + box_size + SPACE_2;
                    } else {
                        indent_px = bq_indent + block_indent;
                    }

                    let right_pad = if meta.kind == LineKind::CodeBlockBody
                        || meta.kind == LineKind::MathBlockBody
                    {
                        SPACE_3
                    } else {
                        0.0
                    };
                    let wrap_width = (self.metrics.wrap_width_px - indent_px - right_pad).max(80.0);

                    if !display_text.is_empty() {
                        let mapped_focus = match &desired_focus {
                            LineFocus::Full => LineFocus::Full,
                            LineFocus::Dimmed => LineFocus::Dimmed,
                            LineFocus::Partial(raw_r) => {
                                match map_raw_range_to_display(
                                    &segments,
                                    raw_r.start,
                                    raw_r.end,
                                    display_text.len(),
                                ) {
                                    Some(disp_r) => LineFocus::Partial(disp_r),
                                    None => LineFocus::Dimmed,
                                }
                            }
                        };

                        let mapped_proof: Vec<LocalProofSpan> = local_proof_spans
                            .iter()
                            .filter_map(|sp| {
                                map_raw_range_to_display(
                                    &segments,
                                    sp.start,
                                    sp.end,
                                    display_text.len(),
                                )
                                .map(|r| LocalProofSpan {
                                    start: r.start,
                                    end: r.end,
                                    severity: sp.severity,
                                })
                            })
                            .collect();

                        let gpui_runs = self.build_gpui_text_runs(
                            &display_text,
                            meta.kind,
                            &runs,
                            &mapped_focus,
                            &mapped_proof,
                        );
                        let shared: SharedString = display_text.into();
                        let shaped_lines = window.text_system().shape_text(
                            shared,
                            px(font_size),
                            &gpui_runs,
                            Some(px(wrap_width)),
                            None,
                        );
                        if let Ok(mut lines) = shaped_lines
                            && let Some(wrapped) = lines.pop()
                        {
                            new_height =
                                f32::from(wrapped.size(px(line_height)).height).max(line_height);
                            shaped = Some(wrapped);
                        }
                    }

                    offset_segments = segments;
                    projected_links = links;
                }
            }
        } else {
            let line_text = ctx.buffer.line_text(line_idx);
            if !line_text.is_empty() {
                let styled_runs = ctx.markdown.line_runs(line_idx);
                let gpui_runs = self.build_gpui_text_runs(
                    &line_text,
                    meta.kind,
                    styled_runs,
                    &desired_focus,
                    &local_proof_spans,
                );

                // Compute exact outdent width for ATX `#` markers so heading text aligns with body prose.
                let outdent_bytes = meta.kind.heading_outdent_bytes();
                outdent_px = if outdent_bytes > 0
                    && outdent_bytes <= line_text.len()
                    && line_text.is_char_boundary(outdent_bytes)
                {
                    let prefix = &line_text[..outdent_bytes];
                    let marker_run = self.make_text_run(
                        prefix.len(),
                        meta.kind,
                        StyleFlags::HEADING_MARKER | StyleFlags::SYNTAX_MARKER,
                        dimmed,
                        None,
                    );
                    let shaped_prefix = window.text_system().shape_line(
                        prefix.to_string().into(),
                        px(font_size),
                        &[marker_run],
                        None,
                    );
                    f32::from(shaped_prefix.width).min(self.metrics.max_outdent_px)
                } else {
                    0.0
                };

                let wrap_width = self.metrics.wrap_width_px + outdent_px;
                let shared: SharedString = line_text.into();
                let shaped_lines = window.text_system().shape_text(
                    shared,
                    px(font_size),
                    &gpui_runs,
                    Some(px(wrap_width)),
                    None,
                );

                if let Ok(mut lines) = shaped_lines
                    && let Some(wrapped) = lines.pop()
                {
                    new_height = f32::from(wrapped.size(px(line_height)).height).max(line_height);
                    shaped = Some(wrapped);
                }
            }
        }

        let entry = &mut self.entries[line_idx];
        entry.line_height_px = line_height;
        entry.outdent_px = outdent_px;
        entry.indent_px = indent_px;
        entry.style_fingerprint = meta.fingerprint;
        entry.line_focus = desired_focus;
        entry.proof_fingerprint = proof_fp;
        entry.table_fingerprint = want_table_fp;
        entry.is_rendered = want_rendered;
        entry.shaped_initialized = true;
        entry.rendered_visual = rendered_visual;
        entry.checkbox = checkbox;
        entry.offset_segments = offset_segments;
        entry.projected_links = projected_links;
        entry.shaped = shaped;

        let delta = new_height - old_height;
        if delta.abs() > 0.01 {
            entry.height_px = new_height;
            for y in &mut self.prefix_y[line_idx + 1..] {
                *y += delta;
            }
            delta
        } else {
            0.0
        }
    }

    fn compute_block_focus(
        buffer: &TextBuffer,
        line_range: Range<usize>,
        focus_range: Option<&Range<usize>>,
    ) -> LineFocus {
        let Some(focus) = focus_range else {
            return LineFocus::Full;
        };
        if line_range.is_empty() {
            return LineFocus::Full;
        }
        let block_start = buffer.line_to_byte(line_range.start);
        let block_end = buffer.line_byte_range(line_range.end.saturating_sub(1)).end;
        if focus.end <= block_start || focus.start >= block_end {
            LineFocus::Dimmed
        } else {
            LineFocus::Full
        }
    }

    fn shape_rendered_table(
        &self,
        table: &TableBlock,
        dimmed: bool,
        window: &Window,
    ) -> RenderedTableLayout {
        const CELL_PAD_X: f32 = SPACE_2;
        const CELL_PAD_Y: f32 = SPACE_2;
        const TOP_MARGIN: f32 = SPACE_1;
        const BOTTOM_MARGIN: f32 = SPACE_1;

        let col_count = table.alignments.len().max(1);
        let table_width = self.metrics.wrap_width_px.max(160.0);
        let table_fs = (self.metrics.font_size_px - 1.0).max(12.0);
        let table_lh = (table_fs * 1.45).round().max(16.0);

        // Pass 1: Measure natural unwrapped width of every column.
        let mut natural_widths = vec![48.0f32; col_count];
        for row in &table.rows {
            for (c_idx, cell) in row.cells.iter().enumerate().take(col_count) {
                if cell.display_text.is_empty() {
                    continue;
                }
                let runs = self.build_table_cell_runs(&cell.display_text, &cell.runs, dimmed);
                let shaped = window.text_system().shape_line(
                    cell.display_text.clone().into(),
                    px(table_fs),
                    &runs,
                    None,
                );
                let w = f32::from(shaped.width) + CELL_PAD_X * 2.0 + 4.0;
                if w > natural_widths[c_idx] {
                    natural_widths[c_idx] = w;
                }
            }
        }

        // Distribute column widths proportionally across `table_width` with a safe minimum width.
        let min_col_w = (table_width / col_count as f32).clamp(32.0, 64.0);
        let sum_nat: f32 = natural_widths.iter().sum::<f32>().max(1.0);
        let mut col_widths = vec![min_col_w; col_count];
        if sum_nat <= table_width {
            let extra = table_width - sum_nat;
            for (i, &nat) in natural_widths.iter().enumerate() {
                col_widths[i] = (nat + extra * (nat / sum_nat)).floor();
            }
        } else {
            let mut remaining_w = table_width;
            let mut flex_sum = 0.0f32;
            let mut fixed = vec![false; col_count];
            for (i, &nat) in natural_widths.iter().enumerate() {
                let scaled = nat * (table_width / sum_nat);
                if scaled <= min_col_w {
                    col_widths[i] = min_col_w;
                    remaining_w -= min_col_w;
                    fixed[i] = true;
                } else {
                    flex_sum += nat;
                }
            }
            let remaining_w = remaining_w.max(0.0);
            if flex_sum > 0.0 {
                for (i, &nat) in natural_widths.iter().enumerate() {
                    if !fixed[i] {
                        col_widths[i] = (remaining_w * (nat / flex_sum)).max(min_col_w).floor();
                    }
                }
            }
        }
        // Absorb rounding pixels into the final column so outer borders align strictly to `table_width`.
        let used: f32 = col_widths.iter().sum();
        if let Some(last) = col_widths.last_mut() {
            *last = (*last + (table_width - used)).max(24.0);
        }

        // Pass 2: Shape each cell wrapped to its column text width and compute row heights.
        let mut rows = Vec::with_capacity(table.rows.len());
        let mut cur_y = TOP_MARGIN;
        for row in &table.rows {
            let mut cells = Vec::with_capacity(col_count);
            let mut cur_x = 0.0f32;
            let mut max_text_h = table_lh;

            for (c_idx, &col_w) in col_widths.iter().enumerate() {
                let text_w = (col_w - CELL_PAD_X * 2.0).max(16.0);
                let alignment = table
                    .alignments
                    .get(c_idx)
                    .copied()
                    .unwrap_or(TableAlignment::Left);
                let (raw_range, links, shaped) = if let Some(cell) = row.cells.get(c_idx) {
                    let shaped = if cell.display_text.is_empty() {
                        None
                    } else {
                        let runs =
                            self.build_table_cell_runs(&cell.display_text, &cell.runs, dimmed);
                        window
                            .text_system()
                            .shape_text(
                                cell.display_text.clone().into(),
                                px(table_fs),
                                &runs,
                                Some(px(text_w)),
                                None,
                            )
                            .ok()
                            .and_then(|mut v| v.pop())
                    };
                    if let Some(w) = &shaped {
                        let h = f32::from(w.size(px(table_lh)).height).max(table_lh);
                        if h > max_text_h {
                            max_text_h = h;
                        }
                    }
                    (cell.raw_range.clone(), cell.links.clone(), shaped)
                } else {
                    (0..0, Vec::new(), None)
                };

                cells.push(RenderedTableCellLayout {
                    x: cur_x,
                    width: col_w,
                    text_x: cur_x + CELL_PAD_X,
                    text_width: text_w,
                    alignment,
                    raw_range,
                    links,
                    shaped,
                });
                cur_x += col_w;
            }

            let row_h = (max_text_h + CELL_PAD_Y * 2.0).round();
            rows.push(RenderedTableRowLayout {
                line_idx: row.line_idx,
                is_header: row.is_header,
                y: cur_y,
                height: row_h,
                cells,
            });
            cur_y += row_h;
        }

        let total_height = cur_y + BOTTOM_MARGIN;
        RenderedTableLayout {
            width: table_width,
            top_margin: TOP_MARGIN,
            total_height,
            line_height_px: table_lh,
            col_widths,
            rows,
            dimmed,
        }
    }

    fn build_table_cell_runs(
        &self,
        display_text: &str,
        styled_runs: &[StyledRun],
        dimmed: bool,
    ) -> Vec<TextRun> {
        let focus = if dimmed {
            LineFocus::Dimmed
        } else {
            LineFocus::Full
        };
        // Use `LineKind::Normal` so table cells render in the clean prose font
        // while inline `code` spans still switch to `mono_font_family`.
        self.build_gpui_text_runs(display_text, LineKind::Normal, styled_runs, &focus, &[])
    }

    fn build_gpui_text_runs(
        &self,
        line_text: &str,
        kind: LineKind,
        styled_runs: &[StyledRun],
        focus: &LineFocus,
        proof_spans: &[LocalProofSpan],
    ) -> Vec<TextRun> {
        let total_len = line_text.len();
        let mut out = Vec::with_capacity(styled_runs.len() + proof_spans.len() * 2 + 2);

        let push_with_proof = |out: &mut Vec<TextRun>,
                               seg_start: usize,
                               seg_end: usize,
                               flags: StyleFlags,
                               dimmed: bool| {
            if seg_start >= seg_end {
                return;
            }
            if proof_spans.is_empty() {
                out.push(self.make_text_run(seg_end - seg_start, kind, flags, dimmed, None));
                return;
            }
            let mut cursor = seg_start;
            for span in proof_spans {
                if span.end <= cursor {
                    continue;
                }
                if span.start >= seg_end {
                    break;
                }
                let p_start = clamp_utf8_floor(line_text, span.start.max(cursor).min(seg_end));
                let p_end = clamp_utf8_floor(line_text, span.end.min(seg_end));
                if p_start > cursor {
                    out.push(self.make_text_run(p_start - cursor, kind, flags, dimmed, None));
                    cursor = p_start;
                }
                if p_end > cursor {
                    out.push(self.make_text_run(
                        p_end - cursor,
                        kind,
                        flags,
                        dimmed,
                        Some(span.severity),
                    ));
                    cursor = p_end;
                }
            }
            if cursor < seg_end {
                out.push(self.make_text_run(seg_end - cursor, kind, flags, dimmed, None));
            }
        };

        let mut push_segment = |seg_start: usize, seg_end: usize, flags: StyleFlags| {
            if seg_start >= seg_end {
                return;
            }
            match focus {
                LineFocus::Full => {
                    push_with_proof(&mut out, seg_start, seg_end, flags, false);
                }
                LineFocus::Dimmed => {
                    push_with_proof(&mut out, seg_start, seg_end, flags, true);
                }
                LineFocus::Partial(active) => {
                    let a_start = clamp_utf8_floor(line_text, active.start.min(total_len));
                    let a_end = clamp_utf8_floor(line_text, active.end.min(total_len));
                    if seg_end <= a_start || seg_start >= a_end {
                        push_with_proof(&mut out, seg_start, seg_end, flags, true);
                    } else {
                        if seg_start < a_start {
                            push_with_proof(&mut out, seg_start, a_start, flags, true);
                        }
                        let mid_start = seg_start.max(a_start);
                        let mid_end = seg_end.min(a_end);
                        if mid_start < mid_end {
                            push_with_proof(&mut out, mid_start, mid_end, flags, false);
                        }
                        if a_end < seg_end {
                            push_with_proof(&mut out, a_end, seg_end, flags, true);
                        }
                    }
                }
            }
        };

        // Guarantee contiguous, non-overlapping coverage of 0..total_len on valid UTF-8 boundaries
        // so GPUI's `shape_text` can never truncate trailing characters on any line.
        let mut covered = 0usize;
        for run in styled_runs {
            let r_start = clamp_utf8_floor(line_text, run.start.max(covered).min(total_len));
            let r_end = clamp_utf8_floor(line_text, run.end.min(total_len));
            if r_start > covered {
                push_segment(covered, r_start, StyleFlags::NONE);
                covered = r_start;
            }
            if r_end > covered {
                push_segment(covered, r_end, run.flags);
                covered = r_end;
            }
        }
        if covered < total_len {
            push_segment(covered, total_len, StyleFlags::NONE);
        }

        out
    }

    fn make_text_run(
        &self,
        len: usize,
        kind: LineKind,
        flags: StyleFlags,
        dimmed: bool,
        proof_severity: Option<DiagnosticSeverity>,
    ) -> TextRun {
        let theme = &self.metrics.theme;
        let is_marker =
            flags.contains(StyleFlags::SYNTAX_MARKER) || flags.contains(StyleFlags::HEADING_MARKER);

        let use_mono = kind.uses_monospace()
            || flags.contains(StyleFlags::INLINE_CODE)
            || flags.contains(StyleFlags::CODE_BLOCK)
            || flags.contains(StyleFlags::INLINE_MATH)
            || flags.contains(StyleFlags::DISPLAY_MATH)
            || flags.contains(StyleFlags::KBD);

        let weight = if is_marker {
            FontWeight::NORMAL
        } else if flags.contains(StyleFlags::BOLD) || flags.contains(StyleFlags::CALLOUT_TITLE) {
            FontWeight::BOLD
        } else if flags.contains(StyleFlags::HEADING)
            || flags.contains(StyleFlags::FOOTNOTE_REF)
            || flags.contains(StyleFlags::KBD)
            || flags.contains(StyleFlags::CODE_KEYWORD)
        {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        };

        let style = if is_marker {
            if flags.contains(StyleFlags::HTML_COMMENT) {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            }
        } else if flags.contains(StyleFlags::ITALIC)
            || flags.contains(StyleFlags::INLINE_MATH)
            || flags.contains(StyleFlags::DISPLAY_MATH)
            || flags.contains(StyleFlags::CODE_COMMENT)
        {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };

        let family_set = if use_mono {
            &self.metrics.mono_font_family
        } else {
            &self.metrics.font_family
        };
        let family = family_set.family_for(weight, style).to_string();

        let color_token: RgbaColor = if dimmed {
            theme.text.dimmed_focus
        } else if kind.heading_level() == Some(6)
            && flags.contains(StyleFlags::HEADING)
            && !is_marker
        {
            theme.text.secondary
        } else {
            resolve_run_color(theme, flags)
        };
        let color: Hsla = theme_color(color_token);

        let background_color = if dimmed {
            None
        } else if flags.contains(StyleFlags::HIGHLIGHT) && !is_marker {
            Some(theme_color(theme.comments.anchor_highlight))
        } else if flags.contains(StyleFlags::KBD) && !is_marker {
            Some(theme_color(theme.surfaces.overlay))
        } else if flags.contains(StyleFlags::INLINE_CODE) || flags.contains(StyleFlags::INLINE_MATH)
        {
            Some(theme_color(theme.surfaces.inline_code))
        } else {
            None
        };

        let underline = if let Some(sev) = proof_severity {
            let underline_token = if dimmed {
                theme.text.dimmed_focus
            } else {
                match sev {
                    DiagnosticSeverity::Spelling => theme.proof.spelling,
                    DiagnosticSeverity::Grammar => theme.proof.grammar,
                    DiagnosticSeverity::Style => theme.proof.style,
                }
            };
            Some(UnderlineStyle {
                thickness: px(1.5),
                color: Some(theme_color(underline_token)),
                wavy: true,
            })
        } else if !is_marker
            && (flags.contains(StyleFlags::LINK_TEXT)
                || flags.contains(StyleFlags::AUTOLINK)
                || flags.contains(StyleFlags::WIKILINK)
                || flags.contains(StyleFlags::UNDERLINE))
        {
            Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(color),
                wavy: false,
            })
        } else {
            None
        };

        let strikethrough = if !is_marker && flags.contains(StyleFlags::STRIKETHROUGH) {
            Some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(color),
            })
        } else {
            None
        };

        TextRun {
            len,
            font: Font {
                family: family.into(),
                features: FontFeatures::default(),
                fallbacks: None,
                weight,
                style,
            },
            color,
            background_color,
            underline,
            strikethrough,
        }
    }

    /// Compute the exact document-space `(local_x, doc_y, line_height_px)` top-left pixel
    /// coordinate and height of the caret at `byte_offset`. Shapes only the cursor's own paragraph.
    pub fn cursor_position(
        &mut self,
        byte_offset: usize,
        ctx: LayoutContext<'_>,
        window: &Window,
    ) -> (f32, f32, f32) {
        let (line_idx, col_byte) = ctx.buffer.byte_to_line_col(byte_offset);
        if line_idx >= self.entries.len() {
            return (0.0, 0.0, self.metrics.line_height_px);
        }
        self.ensure_shaped(line_idx, ctx, window);
        let para_top = self.line_top_y(line_idx);
        let entry = &self.entries[line_idx];
        let lh = entry.line_height_px;
        if let Some(wrapped) = &entry.shaped {
            let (_row_ix, local_x, local_y) = visual_pos_for_col(wrapped, col_byte, lh);
            return (local_x - entry.outdent_px, para_top + local_y, lh);
        }
        (-entry.outdent_px, para_top, lh)
    }

    /// Compute the full character-cell geometry at `byte_offset` for rendering
    /// mode-aware Vim cursors (Block, Bar, Underline, HalfBlock).
    pub fn cursor_cell_geometry(
        &mut self,
        byte_offset: usize,
        ctx: LayoutContext<'_>,
        window: &Window,
    ) -> CursorCellGeometry {
        let (line_idx, col_byte) = ctx.buffer.byte_to_line_col(byte_offset);
        if line_idx >= self.entries.len() {
            let fs = self.metrics.font_size_px;
            return CursorCellGeometry {
                x: 0.0,
                doc_y: 0.0,
                width: (fs * 0.6).round().max(8.0),
                height: self.metrics.line_height_px,
                font_size_px: fs,
                glyph: None,
                uses_mono: true,
            };
        }

        self.ensure_shaped(line_idx, ctx, window);
        let meta = ctx.markdown.line_meta(line_idx);
        let (font_size_px, _) = self.line_font_and_height(meta.kind);
        let default_w = (font_size_px * 0.6).round().max(8.0);
        let para_top = self.line_top_y(line_idx);
        let entry = &self.entries[line_idx];
        let lh = entry.line_height_px;
        let outdent = entry.outdent_px;

        let content = ctx.buffer.line_content_byte_range(line_idx);
        let clamped_byte = ctx.buffer.clamp_to_char_boundary(byte_offset);
        let glyph = if clamped_byte < content.end {
            let next = ctx.buffer.next_char_boundary(clamped_byte);
            let s = ctx.buffer.slice_bytes(clamped_byte..next);
            if s.is_empty() || s == "\t" {
                None
            } else {
                Some(s)
            }
        } else {
            None
        };

        if let Some(wrapped) = &entry.shaped {
            let clamped = col_byte.min(wrapped.len());
            let (row_ix, local_x, local_y) = visual_pos_for_col(wrapped, clamped, lh);
            let x = local_x - outdent;
            let doc_y = para_top + local_y;
            let width = if let Some(g) = &glyph {
                let next_col = (clamped + g.len()).min(wrapped.len());
                let cur_unwrapped = f32::from(wrapped.unwrapped_layout.x_for_index(clamped));
                let next_unwrapped = f32::from(wrapped.unwrapped_layout.x_for_index(next_col));
                let rows = visual_rows_for_wrapped(wrapped);
                let row = &rows[row_ix.min(rows.len().saturating_sub(1))];
                if next_col <= row.end_byte && next_unwrapped > cur_unwrapped {
                    (next_unwrapped - cur_unwrapped).max(4.0)
                } else {
                    default_w
                }
            } else {
                default_w
            };
            return CursorCellGeometry {
                x,
                doc_y,
                width,
                height: lh,
                font_size_px,
                glyph,
                uses_mono: meta.kind.uses_monospace(),
            };
        }

        CursorCellGeometry {
            x: -outdent,
            doc_y: para_top,
            width: default_w,
            height: lh,
            font_size_px,
            glyph,
            uses_mono: meta.kind.uses_monospace(),
        }
    }

    /// Return the inclusive `(top_line, bottom_line)` logical line range intersecting `[visible_top, visible_bottom]`.
    pub fn viewport_logical_line_range(
        &self,
        visible_top: f32,
        visible_bottom: f32,
    ) -> (usize, usize) {
        if self.entries.is_empty() {
            return (0, 0);
        }
        let last = self.entries.len().saturating_sub(1);
        let top = self
            .prefix_y
            .partition_point(|&y| y <= visible_top.max(0.0))
            .saturating_sub(1)
            .min(last);
        let bottom = self
            .prefix_y
            .partition_point(|&y| y <= visible_bottom.max(visible_top))
            .saturating_sub(1)
            .min(last)
            .max(top);
        (top, bottom)
    }

    /// Resolve a mouse click at document-space `(local_x, doc_y)` into a high-level
    /// [`CanvasClickAction`], supporting rendered task checkboxes, `Cmd+Click` links,
    /// Zed-style GFM table cells, collapsed YAML frontmatter, and rendered prose lines.
    pub fn hit_test_click(
        &mut self,
        local_x: f32,
        doc_y: f32,
        cmd_down: bool,
        ctx: LayoutContext<'_>,
        window: &Window,
    ) -> CanvasClickAction {
        if self.entries.is_empty() {
            return CanvasClickAction::MoveCursor { byte_offset: 0 };
        }
        if doc_y <= 0.0 {
            self.ensure_shaped(0, ctx, window);
            return self.hit_test_in_line(0, local_x, 0.0, cmd_down, ctx);
        }
        let total = self.total_height_px();
        if doc_y >= total {
            let last = self.entries.len().saturating_sub(1);
            self.ensure_shaped(last, ctx, window);
            let entry = &self.entries[last];
            if matches!(entry.rendered_visual, RenderedVisual::Collapsed) {
                let end = ctx.buffer.line_content_byte_range(last).end;
                return CanvasClickAction::MoveCursor { byte_offset: end };
            }
            let lh = entry.line_height_px;
            let local_y = (entry.height_px - lh * 0.5).max(0.0);
            return self.hit_test_in_line(last, local_x, local_y, cmd_down, ctx);
        }

        let line_idx = self
            .prefix_y
            .partition_point(|&y| y <= doc_y)
            .saturating_sub(1)
            .min(self.entries.len().saturating_sub(1));
        self.ensure_shaped(line_idx, ctx, window);
        let local_y = (doc_y - self.line_top_y(line_idx)).max(0.0);
        self.hit_test_in_line(line_idx, local_x, local_y, cmd_down, ctx)
    }

    fn hit_test_in_line(
        &self,
        line_idx: usize,
        local_x: f32,
        local_y: f32,
        cmd_down: bool,
        ctx: LayoutContext<'_>,
    ) -> CanvasClickAction {
        let buffer = ctx.buffer;
        let line_start = buffer.line_to_byte(line_idx);
        let entry = &self.entries[line_idx];

        // 1. Rendered GFM table: check cell hit & Cmd+Click links inside cells.
        if let RenderedVisual::Table(table) = &entry.rendered_visual {
            for row in &table.rows {
                if local_y >= row.y && local_y < row.y + row.height {
                    let row_start = buffer.line_to_byte(row.line_idx);
                    for cell in &row.cells {
                        if local_x >= cell.x && local_x < cell.x + cell.width {
                            if cmd_down
                                && !cell.links.is_empty()
                                && let Some(wrapped) = &cell.shaped
                            {
                                let cell_local_y = (local_y - row.y - SPACE_2).max(0.0);
                                let row_ix = (cell_local_y / table.line_height_px.max(1.0))
                                    .floor()
                                    .max(0.0) as usize;
                                let align_shift = table_cell_align_shift(wrapped, cell);
                                let rel_x = (local_x - cell.text_x - align_shift).max(0.0);
                                let col = col_for_visual_row_x(wrapped, row_ix, rel_x);
                                if let Some(link) = cell.links.iter().find(|l| {
                                    col >= l.display_range.start && col <= l.display_range.end
                                }) {
                                    return click_action_for_link(link.kind, &link.url);
                                }
                            }
                            let byte_offset =
                                buffer.clamp_to_char_boundary(row_start + cell.raw_range.start);
                            return CanvasClickAction::MoveCursor { byte_offset };
                        }
                    }
                    return CanvasClickAction::MoveCursor {
                        byte_offset: row_start,
                    };
                }
            }
            return CanvasClickAction::MoveCursor {
                byte_offset: line_start,
            };
        }

        // 2. Collapsed YAML frontmatter bar: clicking jumps into frontmatter (expanding it).
        if matches!(entry.rendered_visual, RenderedVisual::FrontmatterBar { .. }) {
            let target_line = if let Some(fm) = ctx.markdown.frontmatter()
                && fm.line_range.len() > 2
            {
                fm.line_range.start + 1
            } else {
                line_idx
            };
            return CanvasClickAction::MoveCursor {
                byte_offset: buffer.line_to_byte(target_line),
            };
        }

        // 2b. Standalone rendered image card: Cmd+Click opens the file (or remote URL); plain click reveals raw syntax.
        if let RenderedVisual::ImageCard(card) = &entry.rendered_visual {
            if cmd_down {
                if let Some(path) = &card.local_path {
                    return CanvasClickAction::OpenLocalFile { path: path.clone() };
                }
                if !card.url.is_empty() {
                    return CanvasClickAction::OpenLink {
                        url: card.url.clone(),
                    };
                }
            }
            return CanvasClickAction::MoveCursor {
                byte_offset: line_start,
            };
        }

        // 3. Clickable rendered 0px task checkbox (generous 3px hit padding).
        if !cmd_down
            && let Some(cb) = entry.checkbox
            && local_x >= cb.x - 3.0
            && local_x <= cb.x + cb.size + 3.0
            && local_y >= cb.y - 3.0
            && local_y <= cb.y + cb.size + 3.0
        {
            return CanvasClickAction::ToggleCheckbox {
                doc_check_byte: cb.doc_check_byte,
            };
        }

        let Some(wrapped) = &entry.shaped else {
            return CanvasClickAction::MoveCursor {
                byte_offset: line_start,
            };
        };

        let row_ix = (local_y / entry.line_height_px.max(1.0)).floor().max(0.0) as usize;
        let raw_wrapped_x = local_x + entry.outdent_px - entry.indent_px;
        let wrapped_x = raw_wrapped_x.max(0.0);

        // 3b. Clickable raw `[ ]` / `[x]` task checkbox (raw Markdown mode or active revealed line).
        if !cmd_down && !entry.is_rendered {
            let raw_checkbox = ctx
                .markdown
                .task_checkbox_on_line(line_idx)
                .map(|tc| (tc.bracket_range, tc.doc_check_byte))
                .or_else(|| {
                    let meta = ctx.markdown.line_meta(line_idx);
                    if meta.kind.is_code_block() || meta.kind.is_frontmatter() {
                        return None;
                    }
                    let line_content = buffer.line_content_byte_range(line_idx);
                    let line_text = buffer.slice_bytes(line_content.clone());
                    find_task_checkbox_in_line(&line_text).map(|(bracket_range, _)| {
                        let doc_check_byte = line_content.start + bracket_range.start + 1;
                        (bracket_range, doc_check_byte)
                    })
                });
            if let Some((bracket_range, doc_check_byte)) = raw_checkbox {
                let (start_row, start_x, _) =
                    visual_pos_for_col(wrapped, bracket_range.start, entry.line_height_px);
                let (end_row, end_x) =
                    visual_end_pos_for_col(wrapped, bracket_range.start, bracket_range.end);
                if row_ix == start_row
                    && row_ix == end_row
                    && raw_wrapped_x >= start_x - 2.0
                    && raw_wrapped_x <= end_x + 2.0
                {
                    return CanvasClickAction::ToggleCheckbox { doc_check_byte };
                }
            }
        }

        let col = col_for_visual_row_x(wrapped, row_ix, wrapped_x);

        // 4. Cmd+Click on a link (both rendered projected links and raw line links).
        if cmd_down {
            if entry.is_rendered {
                if let Some(link) = entry
                    .projected_links
                    .iter()
                    .find(|l| col >= l.display_range.start && col <= l.display_range.end)
                {
                    return click_action_for_link(link.kind, &link.url);
                }
            } else if let Some(link) = ctx
                .markdown
                .links_on_line(line_idx)
                .iter()
                .find(|l| col >= l.full_range.start && col <= l.full_range.end)
            {
                return click_action_for_link(link.kind, &link.url);
            }
        }

        let raw_col = if entry.is_rendered {
            let raw_len = buffer.line_content_byte_range(line_idx).len();
            map_display_to_raw(&entry.offset_segments, col, raw_len)
        } else {
            col.min(wrapped.len())
        };

        CanvasClickAction::MoveCursor {
            byte_offset: buffer.clamp_to_char_boundary(line_start + raw_col),
        }
    }

    fn visual_row_count(&self, line_idx: usize) -> usize {
        self.entries
            .get(line_idx)
            .and_then(|e| e.shaped.as_ref())
            .map(|w| w.wrap_boundaries.len() + 1)
            .unwrap_or(1)
    }

    /// Move vertically by `delta_visual_lines` (negative = up, positive = down) using
    /// exact discrete visual-row stepping across soft-wrapped rows and mixed-height
    /// paragraphs, preserving `desired_x`.
    /// Returns `(new_byte_offset, preserved_desired_x)`.
    pub fn move_vertical_visual(
        &mut self,
        byte_offset: usize,
        delta_visual_lines: isize,
        desired_x: Option<f32>,
        ctx: LayoutContext<'_>,
        window: &Window,
    ) -> (usize, f32) {
        if self.entries.is_empty() {
            return (byte_offset, desired_x.unwrap_or(0.0));
        }

        let (mut line_idx, col_byte) = ctx.buffer.byte_to_line_col(byte_offset);
        line_idx = line_idx.min(self.entries.len().saturating_sub(1));
        self.ensure_shaped(line_idx, ctx, window);

        let (mut visual_row_ix, cur_x) = {
            let entry = &self.entries[line_idx];
            if let Some(wrapped) = &entry.shaped {
                let (row_ix, local_x, _) =
                    visual_pos_for_col(wrapped, col_byte, entry.line_height_px);
                (row_ix, local_x - entry.outdent_px + entry.indent_px)
            } else {
                (0, -entry.outdent_px + entry.indent_px)
            }
        };

        let target_x = desired_x.unwrap_or(cur_x);
        if delta_visual_lines == 0 {
            return (byte_offset, target_x);
        }

        let mut remaining = delta_visual_lines.unsigned_abs();
        let going_down = delta_visual_lines > 0;
        let last_line = self.entries.len().saturating_sub(1);

        while remaining > 0 {
            if going_down {
                let row_count = self.visual_row_count(line_idx);
                if visual_row_ix + 1 < row_count {
                    let step = remaining.min(row_count - 1 - visual_row_ix);
                    visual_row_ix += step;
                    remaining -= step;
                } else if line_idx < last_line {
                    line_idx += 1;
                    self.ensure_shaped(line_idx, ctx, window);
                    visual_row_ix = 0;
                    remaining -= 1;
                } else {
                    break;
                }
            } else if visual_row_ix > 0 {
                let step = remaining.min(visual_row_ix);
                visual_row_ix -= step;
                remaining -= step;
            } else if line_idx > 0 {
                line_idx -= 1;
                self.ensure_shaped(line_idx, ctx, window);
                visual_row_ix = self.visual_row_count(line_idx).saturating_sub(1);
                remaining -= 1;
            } else {
                break;
            }
        }

        let line_start = ctx.buffer.line_to_byte(line_idx);
        let entry = &self.entries[line_idx];
        let new_offset = if let Some(wrapped) = &entry.shaped {
            let wrapped_x = (target_x + entry.outdent_px - entry.indent_px).max(0.0);
            let col = col_for_visual_row_x(wrapped, visual_row_ix, wrapped_x);
            let raw_col = if entry.is_rendered {
                let raw_len = ctx.buffer.line_content_byte_range(line_idx).len();
                map_display_to_raw(&entry.offset_segments, col, raw_len)
            } else {
                col.min(wrapped.len())
            };
            ctx.buffer.clamp_to_char_boundary(line_start + raw_col)
        } else {
            line_start
        };

        (new_offset, target_x)
    }

    /// Compute sharp-cornered selection rectangles `(local_x, local_y, width, height)`
    /// relative to `(prose_origin_x, paragraph_top_y)`.
    pub fn selection_rects_for_line(
        &self,
        line_idx: usize,
        buffer: &TextBuffer,
        sel_range: Range<usize>,
    ) -> Vec<(f32, f32, f32, f32)> {
        if sel_range.is_empty() || line_idx >= self.entries.len() {
            return Vec::new();
        }
        let entry = &self.entries[line_idx];

        // Rendered GFM tables highlight matching cells when search/comment spans intersect them.
        if let RenderedVisual::Table(table) = &entry.rendered_visual {
            let mut rects = Vec::new();
            for row in &table.rows {
                let r_full = buffer.line_byte_range(row.line_idx);
                if sel_range.end <= r_full.start || sel_range.start >= r_full.end {
                    continue;
                }
                let r_content = buffer.line_content_byte_range(row.line_idx);
                let l_start = sel_range.start.saturating_sub(r_content.start);
                let l_end = sel_range
                    .end
                    .min(r_content.end)
                    .saturating_sub(r_content.start);
                let mut matched_cell = false;
                for cell in &row.cells {
                    if !cell.raw_range.is_empty()
                        && l_start < cell.raw_range.end
                        && l_end > cell.raw_range.start
                    {
                        rects.push((cell.x, row.y, cell.width, row.height));
                        matched_cell = true;
                    }
                }
                if !matched_cell {
                    rects.push((0.0, row.y, table.width, row.height));
                }
            }
            return rects;
        }

        if matches!(
            entry.rendered_visual,
            RenderedVisual::Collapsed
                | RenderedVisual::HorizontalRule
                | RenderedVisual::CodeFenceOpen { .. }
                | RenderedVisual::CodeFenceClose
                | RenderedVisual::MathFenceOpen
                | RenderedVisual::MathFenceClose
                | RenderedVisual::CalloutHeader { .. }
                | RenderedVisual::ImageCard { .. }
                | RenderedVisual::FrontmatterBar { .. }
        ) {
            return Vec::new();
        }

        let full_line = buffer.line_byte_range(line_idx);
        let content_line = buffer.line_content_byte_range(line_idx);

        if sel_range.end <= full_line.start || sel_range.start >= full_line.end {
            return Vec::new();
        }

        let lh = entry.line_height_px;
        let outdent = entry.outdent_px;
        let indent = entry.indent_px;
        let includes_newline = sel_range.end > content_line.end && full_line.end > content_line.end;

        let Some(wrapped) = &entry.shaped else {
            return vec![(indent, 0.0, 8.0, lh)];
        };

        let (local_start, local_end) = if entry.is_rendered {
            let raw_start = sel_range.start.saturating_sub(content_line.start);
            let raw_end = sel_range
                .end
                .min(content_line.end)
                .saturating_sub(content_line.start);
            match map_raw_range_to_display(
                &entry.offset_segments,
                raw_start,
                raw_end,
                wrapped.len(),
            ) {
                Some(r) => (r.start, r.end),
                None => {
                    if includes_newline {
                        (wrapped.len(), wrapped.len())
                    } else {
                        return Vec::new();
                    }
                }
            }
        } else {
            (
                sel_range
                    .start
                    .saturating_sub(content_line.start)
                    .min(wrapped.len()),
                sel_range
                    .end
                    .saturating_sub(content_line.start)
                    .min(wrapped.len()),
            )
        };

        let (row1, start_x, _) = visual_pos_for_col(wrapped, local_start, lh);
        let (row2, end_x) = visual_end_pos_for_col(wrapped, local_start, local_end);

        let x_offset = indent - outdent;
        let x1 = start_x + x_offset;
        let x2 = end_x + x_offset;
        let trailing_pad = if includes_newline { 8.0 } else { 0.0 };

        if row1 == row2 {
            let w = (x2 - x1 + trailing_pad).max(if includes_newline { 8.0 } else { 2.0 });
            vec![(x1, row1 as f32 * lh, w, lh)]
        } else {
            let mut rects = Vec::with_capacity(row2 - row1 + 1);
            let right_edge = self.metrics.wrap_width_px;
            rects.push((x1, row1 as f32 * lh, (right_edge - x1).max(4.0), lh));
            for r in (row1 + 1)..row2 {
                rects.push((
                    x_offset,
                    r as f32 * lh,
                    (right_edge - x_offset).max(4.0),
                    lh,
                ));
            }
            let last_w =
                (x2 - x_offset + trailing_pad).max(if includes_newline { 8.0 } else { 2.0 });
            rects.push((x_offset, row2 as f32 * lh, last_w, lh));
            rects
        }
    }
}

/// Exact half-open byte & pixel span of a single visual row inside a GPUI [`WrappedLine`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct VisualRow {
    row_ix: usize,
    start_byte: usize,
    end_byte: usize,
    start_x: f32,
    end_x: f32,
}

fn visual_rows_for_wrapped(wrapped: &WrappedLine) -> Vec<VisualRow> {
    let unwrapped = &wrapped.unwrapped_layout;
    let total_len = wrapped.len();
    let total_width = f32::from(unwrapped.width);
    let mut rows = Vec::with_capacity(wrapped.wrap_boundaries.len() + 1);

    let mut start_byte = 0usize;
    let mut start_x = 0.0f32;

    for (row_ix, wb) in wrapped.wrap_boundaries.iter().enumerate() {
        let (end_byte, end_x) = unwrapped
            .runs
            .get(wb.run_ix)
            .and_then(|run| run.glyphs.get(wb.glyph_ix))
            .map(|glyph| (glyph.index.min(total_len), f32::from(glyph.position.x)))
            .unwrap_or((total_len, total_width));
        let end_byte = end_byte.max(start_byte);
        let end_x = end_x.max(start_x);
        rows.push(VisualRow {
            row_ix,
            start_byte,
            end_byte,
            start_x,
            end_x,
        });
        start_byte = end_byte;
        start_x = end_x;
    }

    rows.push(VisualRow {
        row_ix: wrapped.wrap_boundaries.len(),
        start_byte,
        end_byte: total_len.max(start_byte),
        start_x,
        end_x: total_width.max(start_x),
    });

    rows
}

/// Locate the visual row containing `col_byte` using half-open `[start_byte, end_byte)`
/// for non-final rows (so a wrap-boundary byte index maps cleanly to the START of the
/// new visual row, avoiding GPUI 0.2.2's off-by-one `position_for_index` behavior).
fn visual_pos_for_col(
    wrapped: &WrappedLine,
    col_byte: usize,
    line_height: f32,
) -> (usize, f32, f32) {
    let clamped = col_byte.min(wrapped.len());
    let rows = visual_rows_for_wrapped(wrapped);
    let last_ix = rows.len().saturating_sub(1);

    for row in &rows {
        if clamped < row.end_byte || row.row_ix == last_ix {
            let x =
                (f32::from(wrapped.unwrapped_layout.x_for_index(clamped)) - row.start_x).max(0.0);
            let y = row.row_ix as f32 * line_height;
            return (row.row_ix, x, y);
        }
    }

    (0, 0.0, 0.0)
}

/// Locate the visual end position of a selection slice `local_start..local_end`:
/// when `local_end > local_start` lands exactly on a wrap boundary, anchor the end
/// highlight at the right edge of the preceding row rather than wrapping an empty sliver.
fn visual_end_pos_for_col(
    wrapped: &WrappedLine,
    local_start: usize,
    local_end: usize,
) -> (usize, f32) {
    let clamped_end = local_end.min(wrapped.len());
    let rows = visual_rows_for_wrapped(wrapped);
    let last_ix = rows.len().saturating_sub(1);

    for row in &rows {
        let on_this_row = if clamped_end > local_start {
            clamped_end <= row.end_byte || row.row_ix == last_ix
        } else {
            clamped_end < row.end_byte || row.row_ix == last_ix
        };
        if on_this_row {
            let x = (f32::from(wrapped.unwrapped_layout.x_for_index(clamped_end)) - row.start_x)
                .max(0.0);
            return (row.row_ix, x);
        }
    }

    (0, 0.0)
}

/// Hit-test `wrapped_x` within a specific `row_ix`, strictly staying within that visual
/// row's byte range so right-margin clicks/motions on wrapped rows never spill into the next row.
fn col_for_visual_row_x(wrapped: &WrappedLine, row_ix: usize, wrapped_x: f32) -> usize {
    let rows = visual_rows_for_wrapped(wrapped);
    let last_ix = rows.len().saturating_sub(1);
    let row = &rows[row_ix.min(last_ix)];
    let is_last_row = row.row_ix == last_ix;

    let max_byte_on_row = if is_last_row {
        row.end_byte
    } else if row.end_byte > row.start_byte {
        prev_char_boundary_str(wrapped.text.as_ref(), row.end_byte).max(row.start_byte)
    } else {
        row.start_byte
    };

    if wrapped_x <= 0.0 {
        return row.start_byte;
    }

    let target_unwrapped_x = row.start_x + wrapped_x;
    if target_unwrapped_x >= row.end_x {
        return max_byte_on_row;
    }

    wrapped
        .unwrapped_layout
        .closest_index_for_x(px(target_unwrapped_x))
        .clamp(row.start_byte, max_byte_on_row)
}

fn prev_char_boundary_str(s: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(s.len());
    if byte_idx == 0 {
        return 0;
    }
    byte_idx -= 1;
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

fn table_cell_align_shift(wrapped: &WrappedLine, cell: &RenderedTableCellLayout) -> f32 {
    if !wrapped.wrap_boundaries.is_empty() {
        return 0.0;
    }
    let line_w = f32::from(wrapped.unwrapped_layout.width);
    match cell.alignment {
        TableAlignment::Left => 0.0,
        TableAlignment::Center => ((cell.text_width - line_w) * 0.5).max(0.0),
        TableAlignment::Right => (cell.text_width - line_w).max(0.0),
    }
}

fn clamp_utf8_floor(s: &str, mut byte_idx: usize) -> usize {
    byte_idx = byte_idx.min(s.len());
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

/// Semantic accent color token for GFM Alerts / Callouts (zero hardcoded colors).
pub fn callout_accent_token(theme: &Theme, kind: CalloutKind) -> RgbaColor {
    match kind {
        CalloutKind::Note => theme.text.accent,
        CalloutKind::Tip => theme.status.success,
        CalloutKind::Important => theme.markdown.heading,
        CalloutKind::Warning => theme.status.warning,
        CalloutKind::Caution => theme.status.error,
    }
}

fn click_action_for_link(kind: LinkKind, target: &str) -> CanvasClickAction {
    match kind {
        LinkKind::Url => CanvasClickAction::OpenLink {
            url: target.to_string(),
        },
        LinkKind::WikiLink => CanvasClickAction::OpenWikiLink {
            target: target.to_string(),
        },
        LinkKind::Footnote => CanvasClickAction::JumpToFootnote {
            label: target.to_string(),
        },
    }
}

/// Resolve the semantic theme color token for a non-dimmed styled Markdown run.
fn resolve_run_color(theme: &Theme, flags: StyleFlags) -> RgbaColor {
    if flags.contains(StyleFlags::HTML_COMMENT) {
        theme.text.muted
    } else if flags.contains(StyleFlags::HEADING_MARKER) {
        theme.markdown.heading_marker
    } else if flags.contains(StyleFlags::TABLE_BORDER) {
        theme.markdown.table_border
    } else if flags.contains(StyleFlags::SYNTAX_MARKER) {
        theme.markdown.syntax_marker
    } else if flags.contains(StyleFlags::FRONTMATTER) {
        theme.markdown.frontmatter
    } else if flags.contains(StyleFlags::CODE_COMMENT) {
        theme.text.muted
    } else if flags.contains(StyleFlags::CODE_STRING) {
        theme.status.success
    } else if flags.contains(StyleFlags::CODE_KEYWORD) {
        theme.markdown.heading
    } else if flags.contains(StyleFlags::CODE_NUMBER) {
        theme.markdown.bold
    } else if flags.contains(StyleFlags::CALLOUT_TITLE) || flags.contains(StyleFlags::FOOTNOTE_REF)
    {
        theme.text.accent
    } else if flags.contains(StyleFlags::TASK_CHECKED) && flags.contains(StyleFlags::STRIKETHROUGH)
    {
        theme.text.muted
    } else if flags.contains(StyleFlags::TASK_CHECKED) {
        theme.status.success
    } else if flags.contains(StyleFlags::LIST_MARKER) {
        theme.markdown.list_marker
    } else if flags.contains(StyleFlags::KBD) {
        theme.text.primary
    } else if flags.contains(StyleFlags::INLINE_MATH) || flags.contains(StyleFlags::DISPLAY_MATH) {
        theme.markdown.italic
    } else if flags.contains(StyleFlags::INLINE_CODE) || flags.contains(StyleFlags::CODE_BLOCK) {
        theme.markdown.code
    } else if flags.contains(StyleFlags::LINK_URL) {
        theme.markdown.link_url
    } else if flags.contains(StyleFlags::WIKILINK) || flags.contains(StyleFlags::LINK_TEXT) {
        theme.markdown.link_text
    } else if flags.contains(StyleFlags::IMAGE_ALT) {
        theme.markdown.italic
    } else if flags.contains(StyleFlags::STRIKETHROUGH) {
        theme.markdown.strikethrough
    } else if flags.contains(StyleFlags::HEADING) {
        theme.markdown.heading
    } else if flags.contains(StyleFlags::BOLD) {
        theme.markdown.bold
    } else if flags.contains(StyleFlags::ITALIC) {
        theme.markdown.italic
    } else if flags.contains(StyleFlags::BLOCKQUOTE) {
        theme.markdown.blockquote_text
    } else {
        theme.text.primary
    }
}

/// Collect non-overlapping, validated line-local Harper diagnostic underline spans
/// for `line_idx` in O(log N + K) time via binary search on the sorted diagnostic slice.
fn collect_local_proof_spans(
    buffer: &TextBuffer,
    line_idx: usize,
    diagnostics: &[ProofDiagnostic],
) -> Vec<LocalProofSpan> {
    if diagnostics.is_empty() {
        return Vec::new();
    }
    let content = buffer.line_content_byte_range(line_idx);
    if content.is_empty() {
        return Vec::new();
    }

    let first = diagnostics.partition_point(|d| d.byte_range.end <= content.start);
    let mut out = Vec::new();
    let doc_len = buffer.len_bytes();

    for diag in &diagnostics[first..] {
        if diag.byte_range.start >= content.end {
            break;
        }
        if diag.byte_range.is_empty() || diag.byte_range.end > doc_len {
            continue;
        }
        // Guard against stale byte offsets during debounce after edits: only underline
        // spans whose current buffer slice still matches the offending text.
        if buffer.slice_bytes(diag.byte_range.clone()) != diag.offending_text {
            continue;
        }
        let local_start = diag.byte_range.start.saturating_sub(content.start);
        let local_end = diag
            .byte_range
            .end
            .min(content.end)
            .saturating_sub(content.start);
        if local_start < local_end {
            out.push(LocalProofSpan {
                start: local_start,
                end: local_end,
                severity: diag.severity,
            });
        }
    }

    out
}

fn fingerprint_proof_spans(spans: &[LocalProofSpan]) -> u64 {
    if spans.is_empty() {
        return 0;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    spans.hash(&mut hasher);
    hasher.finish()
}
