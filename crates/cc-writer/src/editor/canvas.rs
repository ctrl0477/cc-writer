//! Custom viewport-scoped GPUI `Element` for the distraction-free Markdown canvas.
//!
//! Only shapes and paints paragraphs intersecting the visible viewport (+ overscan),
//! maintains centered prose measure with outdented `#` heading markers, typewriter
//! scrolling, block-level Markdown decorations (code blocks, blockquotes, horizontal
//! rules, tables), Focus Dimming, search match highlights, Visual Char/Line/Block
//! selections, distinct Vim mode cursors (block / thin bar / underline / half-block),
//! and zero persistent scrollbars or chrome.

use crate::editor::EditorView;
use crate::editor::images::{ImageRoots, decode_file};
use crate::editor::layout::{
    IMAGE_CAPTION_ROW_PX, LayoutContext, LayoutMetrics, LineFocus, RenderedVisual,
    callout_accent_token,
};
use crate::ui::{
    AppConfigGlobal, AppTheme, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_8, resolve_font_family,
    theme_color,
};
use ccw_core::markdown::{ActiveReveal, LineKind, TableAlignment, active_focus_range};
use ccw_core::vim::{CursorShape, ScrollCommand, VimMode, VisualSelectionPaint};
use gpui::{
    App, Bounds, Corners, Element, ElementId, ElementInputHandler, Entity, FocusHandle, Font,
    FontFeatures, FontStyle, FontWeight, GlobalElementId, Hsla, InspectorElementId, IntoElement,
    LayoutId, Pixels, Point, RenderImage, ShapedLine, Style, TextAlign, TextRun, Window,
    WrappedLine, fill, point, px, relative, size,
};
use std::path::Path;
use std::sync::Arc;

struct VisibleLinePaint {
    origin_x: f32,
    screen_y: f32,
    line_height_px: f32,
    wrapped: WrappedLine,
}

struct VisibleTableCellPaint {
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line_height_px: f32,
    align: TextAlign,
    wrapped: WrappedLine,
}

struct CursorPaint {
    rect: Bounds<Pixels>,
    color: Hsla,
    /// Optional high-contrast glyph painted over solid block cursors.
    block_glyph: Option<(Point<Pixels>, f32, ShapedLine)>,
}

/// Prepaint snapshot passed to the paint phase for the current frame.
pub struct EditorCanvasPrepaint {
    visible_lines: Vec<VisibleLinePaint>,
    visible_table_cells: Vec<VisibleTableCellPaint>,
    visible_labels: Vec<(Point<Pixels>, f32, ShapedLine)>,
    decoration_quads: Vec<(Bounds<Pixels>, Hsla)>,
    /// Decoded image previews: bounds, picture, and whether to draw it dimmed (grayscale).
    visible_images: Vec<(Bounds<Pixels>, Arc<RenderImage>, bool)>,
    comment_quads: Vec<(Bounds<Pixels>, Hsla)>,
    search_quads: Vec<(Bounds<Pixels>, Hsla)>,
    selection_quads: Vec<Bounds<Pixels>>,
    cursor_paint: Option<CursorPaint>,
    focus_handle: FocusHandle,
    focused: bool,
}

pub struct EditorCanvasElement {
    editor: Entity<EditorView>,
}

impl EditorCanvasElement {
    pub fn new(editor: Entity<EditorView>) -> Self {
        Self { editor }
    }
}

impl IntoElement for EditorCanvasElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EditorCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = EditorCanvasPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: size(relative(1.0).into(), relative(1.0).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = cx.global::<AppTheme>().0.clone();
        let (
            line_width_px,
            font_size_px,
            line_height_cfg,
            heading_scale,
            font_family,
            mono_font_family,
            typewriter_scrolling,
            typewriter_offset_cfg,
            focus_mode,
            render_markdown,
            show_proof_underlines,
        ) = {
            let cfg = &cx.global::<AppConfigGlobal>().0;
            (
                cfg.editor.line_width_px,
                cfg.appearance.font_size_px,
                cfg.appearance.line_height,
                cfg.appearance.heading_scale,
                cfg.appearance.font_family.clone(),
                cfg.appearance.mono_font_family.clone(),
                cfg.editor.typewriter_scrolling,
                cfg.editor.typewriter_offset,
                cfg.editor.focus_dimming,
                cfg.editor.render_markdown,
                cfg.proofing.enabled && cfg.proofing.inline_underlines,
            )
        };

        let vp_w = f32::from(bounds.size.width).max(1.0);
        let vp_h = f32::from(bounds.size.height).max(1.0);
        let horizontal_margin = SPACE_8 * 2.0;
        let prose_width = line_width_px.min((vp_w - horizontal_margin).max(160.0));
        let prose_origin_x = f32::from(bounds.origin.x) + (vp_w - prose_width) * 0.5;
        let max_outdent_px = (prose_origin_x - f32::from(bounds.origin.x) - SPACE_4).max(0.0);

        let font_size = font_size_px.clamp(10.0, 48.0);
        let line_height_ratio = line_height_cfg.clamp(1.1, 2.5);
        let line_height = (font_size * line_height_ratio).round().max(14.0);
        let typewriter_offset = typewriter_offset_cfg.clamp(0.15, 0.85);
        let top_padding = if typewriter_scrolling {
            (vp_h * typewriter_offset).round()
        } else {
            SPACE_8 * 2.0
        };
        let overscan_px = line_height * 6.0;

        let resolved_prose_font = resolve_font_family(&font_family, false, window);
        let resolved_mono_font = resolve_font_family(&mono_font_family, true, window);

        let metrics = LayoutMetrics {
            wrap_width_px: prose_width,
            max_outdent_px,
            font_size_px: font_size,
            line_height_ratio,
            line_height_px: line_height,
            heading_scale,
            font_family: resolved_prose_font.clone(),
            mono_font_family: resolved_mono_font.clone(),
            theme: theme.clone(),
        };

        let focus_handle = self.editor.read(cx).focus_handle.clone();
        let focused = focus_handle.is_focused(window);

        self.editor.update(cx, |view, cx| {
            view.last_bounds = bounds;
            view.last_prose_origin_x = prose_origin_x;
            view.last_top_padding = top_padding;
            view.viewport_height = vp_h;

            // Relative image paths resolve against the note's folder, then its cached vault root
            // (zero filesystem syscalls on the render path).
            let image_roots = ImageRoots {
                note_dir: view
                    .buffer
                    .path()
                    .and_then(Path::parent)
                    .map(Path::to_path_buf),
                vault_root: view
                    .active_doc_vault
                    .as_ref()
                    .map(|(vault, _)| vault.root().to_path_buf()),
            };

            view.markdown_cache.sync(&view.buffer);
            let markdown = view.markdown_cache.document();
            let focus_range = active_focus_range(&view.buffer, markdown, focus_mode);
            let visual_paint = view.vim.visual_selection_paint(&view.buffer);
            let visual_reveal_range = match &visual_paint {
                VisualSelectionPaint::None => None,
                VisualSelectionPaint::Range(r) => (!r.is_empty()).then_some(r.clone()),
                VisualSelectionPaint::Block(lines) => {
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
            };
            let active_reveal = render_markdown
                .then(|| ActiveReveal::compute(&view.buffer, markdown, visual_reveal_range));
            let proof_diagnostics = if show_proof_underlines {
                view.proof_report.diagnostics.as_slice()
            } else {
                &[]
            };
            let layout_ctx = LayoutContext {
                buffer: &view.buffer,
                markdown,
                focus_range: focus_range.as_ref(),
                proof_diagnostics,
                render_markdown,
                active_reveal: active_reveal.as_ref(),
            };

            view.layout_cache.set_image_roots(image_roots);
            view.layout_cache.sync(&view.buffer, markdown, metrics);

            // Shape the cursor paragraph and align scroll when requested (`zz`/`zt`/`zb` or typewriter).
            let cursor_offset = view.buffer.cursor();
            let (_cursor_x, cursor_doc_y, cursor_lh) =
                view.layout_cache
                    .cursor_position(cursor_offset, layout_ctx, window);

            let explicit_scroll = view.pending_scroll_cmd.take();
            let aligned_typewriter = view.needs_typewriter_align && explicit_scroll.is_none();

            if let Some(scroll_cmd) = explicit_scroll {
                match scroll_cmd {
                    ScrollCommand::CenterCursor => {
                        view.scroll_y = (cursor_doc_y + top_padding - vp_h * 0.5).max(0.0);
                    }
                    ScrollCommand::CursorToTop => {
                        view.scroll_y = (cursor_doc_y + top_padding - SPACE_8).max(0.0);
                    }
                    ScrollCommand::CursorToBottom => {
                        view.scroll_y = (cursor_doc_y + cursor_lh + top_padding - vp_h
                            + SPACE_8 * 2.0)
                            .max(0.0);
                    }
                    ScrollCommand::HalfPageDown
                    | ScrollCommand::HalfPageUp
                    | ScrollCommand::PageDown
                    | ScrollCommand::PageUp => {
                        view.scroll_y = cursor_doc_y.max(0.0);
                    }
                }
                view.needs_typewriter_align = false;
            } else if view.needs_typewriter_align {
                if typewriter_scrolling {
                    view.scroll_y = cursor_doc_y.max(0.0);
                } else {
                    let margin = line_height * 2.0;
                    let visible_top = view.scroll_y;
                    let visible_bottom = view.scroll_y + vp_h - top_padding;
                    if cursor_doc_y < visible_top + margin {
                        view.scroll_y = (cursor_doc_y - margin).max(0.0);
                    } else if cursor_doc_y + cursor_lh > visible_bottom - margin {
                        view.scroll_y =
                            (cursor_doc_y + cursor_lh + margin - (vp_h - top_padding)).max(0.0);
                    }
                }
                view.needs_typewriter_align = false;
            }

            let max_scroll = view.layout_cache.total_height_px().max(0.0);
            view.scroll_y = view.scroll_y.clamp(0.0, max_scroll);

            // Compute visible range in document coordinates.
            let visible_doc_top = (view.scroll_y - top_padding).max(0.0);
            let visible_doc_bottom = (view.scroll_y - top_padding + vp_h).max(0.0);
            let mut visible_lines = view.layout_cache.visible_line_range(
                visible_doc_top,
                visible_doc_bottom,
                overscan_px,
            );

            // Shape ONLY the visible + overscan paragraphs.
            for line_idx in visible_lines.clone() {
                let delta = view
                    .layout_cache
                    .ensure_shaped(line_idx, layout_ctx, window);
                if delta.abs() > 0.01 && view.layout_cache.line_top_y(line_idx) < visible_doc_top {
                    view.scroll_y = (view.scroll_y + delta).max(0.0);
                }
            }

            // Recompute cursor cell & visible lines after shaping visible paragraphs.
            let cursor_cell =
                view.layout_cache
                    .cursor_cell_geometry(cursor_offset, layout_ctx, window);
            if aligned_typewriter
                && typewriter_scrolling
                && (cursor_cell.doc_y - cursor_doc_y).abs() > 0.5
            {
                view.scroll_y = cursor_cell.doc_y.max(0.0);
            }
            let visible_doc_top = (view.scroll_y - top_padding).max(0.0);
            let visible_doc_bottom = (view.scroll_y - top_padding + vp_h).max(0.0);
            visible_lines = view.layout_cache.visible_line_range(
                visible_doc_top,
                visible_doc_bottom,
                overscan_px,
            );
            for line_idx in visible_lines.clone() {
                view.layout_cache
                    .ensure_shaped(line_idx, layout_ctx, window);
            }
            // Keep decoded previews bounded: off-screen cards (other than the cursor line) let go
            // of their pictures, then unreferenced ones are evicted and their GPU tiles dropped.
            let cursor_line = view.buffer.byte_to_line(cursor_offset);
            view.layout_cache
                .trim_image_previews(visible_lines.clone(), cursor_line);
            for retired in view.layout_cache.take_retired_images() {
                let _ = window.drop_image(retired);
            }
            // Decode newly referenced pictures off the render path; repaint as each one lands.
            for request in view.layout_cache.take_image_decode_requests() {
                cx.spawn(async move |this, cx| {
                    let path = request.path.clone();
                    let decoded = cx
                        .background_executor()
                        .spawn(async move { decode_file(&path) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if view.layout_cache.finish_image_decode(request, decoded) {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }

            let doc_screen_top_y = f32::from(bounds.origin.y) + top_padding - view.scroll_y;

            // Collect sharp 0px block-level Markdown decorations, labels, and rendered tables.
            let mut decoration_quads: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
            let mut visible_table_cells: Vec<VisibleTableCellPaint> = Vec::new();
            let mut visible_labels: Vec<(Point<Pixels>, f32, ShapedLine)> = Vec::new();
            let mut visible_images: Vec<(Bounds<Pixels>, Arc<RenderImage>, bool)> = Vec::new();

            let canvas_bg = theme_color(theme.surfaces.canvas);
            let pane_bg = theme_color(theme.surfaces.pane);
            let overlay_bg = theme_color(theme.surfaces.overlay);
            let code_bg = theme_color(theme.surfaces.code_block);
            let subtle_border = theme_color(theme.borders.subtle);
            let default_border = theme_color(theme.borders.default);
            let accent_color = theme_color(theme.text.accent);
            let bq_bar_color = theme_color(theme.markdown.blockquote_bar);
            let hr_color = theme_color(theme.markdown.horizontal_rule);
            let table_border_color = theme_color(theme.markdown.table_border);
            let fm_color = theme_color(theme.markdown.frontmatter);
            let list_marker_color = theme_color(theme.markdown.list_marker);
            let success_color = theme_color(theme.status.success);
            let dimmed_color = theme_color(theme.text.dimmed_focus);

            for line_idx in visible_lines.clone() {
                let Some(entry) = view.layout_cache.entry(line_idx) else {
                    continue;
                };
                if matches!(entry.rendered_visual, RenderedVisual::Collapsed) {
                    continue;
                }
                let meta = markdown.line_meta(line_idx);
                let screen_y = doc_screen_top_y + view.layout_cache.line_top_y(line_idx);
                let para_h = entry.height_px;
                let line_dimmed = matches!(entry.line_focus, LineFocus::Dimmed);

                // A. Zed-style rendered GFM table (0px grid, header tint, zebra rows, column alignment).
                if let RenderedVisual::Table(table) = &entry.rendered_visual {
                    let tx = prose_origin_x;
                    let outer_border = if table.dimmed {
                        dimmed_color
                    } else {
                        table_border_color
                    };
                    let inner_border = if table.dimmed {
                        dimmed_color
                    } else {
                        subtle_border
                    };

                    let mut body_row_idx = 0usize;
                    let table_top = screen_y + table.top_margin;
                    let mut table_bottom = table_top;

                    for row in &table.rows {
                        let ry = screen_y + row.y;
                        table_bottom = ry + row.height;
                        let row_bg = if row.is_header {
                            overlay_bg
                        } else {
                            let bg = if body_row_idx % 2 == 1 {
                                pane_bg
                            } else {
                                canvas_bg
                            };
                            body_row_idx += 1;
                            bg
                        };

                        // Row surface fill.
                        decoration_quads.push((
                            Bounds::new(
                                point(px(tx), px(ry)),
                                size(px(table.width), px(row.height)),
                            ),
                            row_bg,
                        ));

                        // Row bottom horizontal divider (stronger below header row).
                        let h_div_color = if row.is_header {
                            outer_border
                        } else {
                            inner_border
                        };
                        decoration_quads.push((
                            Bounds::new(
                                point(px(tx), px(ry + row.height - 1.0)),
                                size(px(table.width), px(1.0)),
                            ),
                            h_div_color,
                        ));

                        // Collect shaped cell text for stage 5 painting.
                        for cell in &row.cells {
                            if let Some(wrapped) = &cell.shaped {
                                let cell_origin = point(px(tx + cell.text_x), px(ry + SPACE_2));
                                let cell_bounds = Bounds::new(
                                    cell_origin,
                                    size(
                                        px(cell.text_width),
                                        px((row.height - SPACE_2 * 2.0).max(table.line_height_px)),
                                    ),
                                );
                                let align = match cell.alignment {
                                    TableAlignment::Left => TextAlign::Left,
                                    TableAlignment::Center => TextAlign::Center,
                                    TableAlignment::Right => TextAlign::Right,
                                };
                                visible_table_cells.push(VisibleTableCellPaint {
                                    origin: cell_origin,
                                    bounds: cell_bounds,
                                    line_height_px: table.line_height_px,
                                    align,
                                    wrapped: wrapped.clone(),
                                });
                            }
                        }
                    }

                    let table_h = (table_bottom - table_top).max(0.0);
                    if table_h > 0.0 {
                        // Inner vertical column dividers.
                        let mut col_x = tx;
                        for (i, &cw) in table.col_widths.iter().enumerate() {
                            if i > 0 {
                                decoration_quads.push((
                                    Bounds::new(
                                        point(px(col_x), px(table_top)),
                                        size(px(1.0), px(table_h)),
                                    ),
                                    inner_border,
                                ));
                            }
                            col_x += cw;
                        }
                        // Outer 1px 0px-corner table frame (top, bottom, left, right).
                        decoration_quads.push((
                            Bounds::new(
                                point(px(tx), px(table_top)),
                                size(px(table.width), px(1.0)),
                            ),
                            outer_border,
                        ));
                        decoration_quads.push((
                            Bounds::new(
                                point(px(tx), px(table_bottom - 1.0)),
                                size(px(table.width), px(1.0)),
                            ),
                            outer_border,
                        ));
                        decoration_quads.push((
                            Bounds::new(point(px(tx), px(table_top)), size(px(1.0), px(table_h))),
                            outer_border,
                        ));
                        decoration_quads.push((
                            Bounds::new(
                                point(px(tx + table.width - 1.0), px(table_top)),
                                size(px(1.0), px(table_h)),
                            ),
                            outer_border,
                        ));
                    }
                    continue;
                }

                // B. Collapsed YAML frontmatter bar.
                if let RenderedVisual::FrontmatterBar { label } = &entry.rendered_visual {
                    let bar_y = screen_y + 2.0;
                    let bar_h = (para_h - 4.0).max(16.0);
                    let border_c = if line_dimmed {
                        dimmed_color
                    } else {
                        subtle_border
                    };
                    let accent_c = if line_dimmed { dimmed_color } else { fm_color };

                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(bar_y)),
                            size(px(prose_width), px(bar_h)),
                        ),
                        pane_bg,
                    ));
                    // Top, bottom, right 1px border + 2px left accent strip.
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(bar_y)),
                            size(px(prose_width), px(1.0)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(bar_y + bar_h - 1.0)),
                            size(px(prose_width), px(1.0)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x + prose_width - 1.0), px(bar_y)),
                            size(px(1.0), px(bar_h)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(bar_y)),
                            size(px(2.0), px(bar_h)),
                        ),
                        accent_c,
                    ));
                    visible_labels.push((
                        point(px(prose_origin_x + SPACE_3), px(bar_y + SPACE_1)),
                        bar_h - SPACE_1 * 2.0,
                        label.clone(),
                    ));
                    continue;
                }

                // B2. Rendered GFM Alert / Callout header card.
                if let RenderedVisual::CalloutHeader { kind, label } = &entry.rendered_visual {
                    let accent_c = if line_dimmed {
                        dimmed_color
                    } else {
                        theme_color(callout_accent_token(&theme, *kind))
                    };
                    let border_c = if line_dimmed {
                        dimmed_color
                    } else {
                        subtle_border
                    };
                    let is_last = markdown
                        .callout_at_line(line_idx)
                        .is_some_and(|c| c.line_range.end.saturating_sub(1) == line_idx);

                    // Header background strip.
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y)),
                            size(px(prose_width), px(para_h)),
                        ),
                        overlay_bg,
                    ));
                    // 3px colored left accent bar + 1px top/right borders.
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y)),
                            size(px(3.0), px(para_h)),
                        ),
                        accent_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y)),
                            size(px(prose_width), px(1.0)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x + prose_width - 1.0), px(screen_y)),
                            size(px(1.0), px(para_h)),
                        ),
                        border_c,
                    ));
                    if is_last {
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x), px(screen_y + para_h - 1.0)),
                                size(px(prose_width), px(1.0)),
                            ),
                            border_c,
                        ));
                    }
                    visible_labels.push((
                        point(px(prose_origin_x + SPACE_3), px(screen_y + SPACE_1)),
                        para_h - SPACE_1 * 2.0,
                        label.clone(),
                    ));
                    continue;
                }

                // B3. Standalone image card (`![alt](url)`): framed preview with caption, or a text-only state.
                if let RenderedVisual::ImageCard(card) = &entry.rendered_visual {
                    let badge = &card.badge;
                    let title = &card.title;
                    let subtitle = &card.subtitle;
                    let card_y = screen_y + SPACE_1;
                    let card_h = card.card_h;
                    let border_c = if line_dimmed {
                        dimmed_color
                    } else {
                        subtle_border
                    };
                    let bar_c = if line_dimmed {
                        dimmed_color
                    } else {
                        accent_color
                    };

                    // Card background + 1px 0px-corner border + 3px left accent bar.
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(card_y)),
                            size(px(prose_width), px(card_h)),
                        ),
                        pane_bg,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(card_y)),
                            size(px(prose_width), px(1.0)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(card_y + card_h - 1.0)),
                            size(px(prose_width), px(1.0)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x + prose_width - 1.0), px(card_y)),
                            size(px(1.0), px(card_h)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(card_y)),
                            size(px(3.0), px(card_h)),
                        ),
                        bar_c,
                    ));

                    // Picture sits above the caption row, centered in the card.
                    let caption_y = match &card.preview {
                        Some(preview) => {
                            let img_y = card_y + SPACE_2;
                            let img_x = prose_origin_x + (prose_width - preview.width) * 0.5;
                            visible_images.push((
                                Bounds::new(
                                    point(px(img_x), px(img_y)),
                                    size(px(preview.width), px(preview.height)),
                                ),
                                preview.image.clone(),
                                line_dimmed,
                            ));
                            img_y + preview.height + SPACE_1
                        }
                        None => card_y,
                    };
                    let has_preview = card.preview.is_some();
                    let row_h = if has_preview {
                        IMAGE_CAPTION_ROW_PX
                    } else {
                        card_h
                    };

                    // `IMG`/`MISSING` tag box with >= 4px inner clearance.
                    let badge_w = (f32::from(badge.width) + SPACE_3).max(32.0);
                    let badge_h = 20.0;
                    let badge_x = prose_origin_x + SPACE_3;
                    let badge_y = caption_y + ((row_h - badge_h) * 0.5).round();
                    decoration_quads.push((
                        Bounds::new(
                            point(px(badge_x), px(badge_y)),
                            size(px(badge_w), px(badge_h)),
                        ),
                        overlay_bg,
                    ));
                    decoration_quads.push((
                        Bounds::new(point(px(badge_x), px(badge_y)), size(px(badge_w), px(1.0))),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(badge_x), px(badge_y + badge_h - 1.0)),
                            size(px(badge_w), px(1.0)),
                        ),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(point(px(badge_x), px(badge_y)), size(px(1.0), px(badge_h))),
                        border_c,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(badge_x + badge_w - 1.0), px(badge_y)),
                            size(px(1.0), px(badge_h)),
                        ),
                        border_c,
                    ));
                    let bx_text = badge_x + ((badge_w - f32::from(badge.width)) * 0.5).max(SPACE_1);
                    visible_labels.push((point(px(bx_text), px(badge_y)), badge_h, badge.clone()));

                    // Title (alt text) + muted URL/path. With a preview, the path follows the title on the caption row when it fits.
                    let text_x = badge_x + badge_w + SPACE_3;
                    if has_preview {
                        let title_y = caption_y + ((row_h - 20.0) * 0.5).round();
                        visible_labels.push((point(px(text_x), px(title_y)), 20.0, title.clone()));
                        let sub_x = text_x + f32::from(title.width) + SPACE_3;
                        let sub_right = prose_origin_x + prose_width - SPACE_3;
                        if sub_x + f32::from(subtitle.width) <= sub_right {
                            visible_labels.push((
                                point(px(sub_x), px(title_y + 2.0)),
                                16.0,
                                subtitle.clone(),
                            ));
                        }
                    } else {
                        visible_labels.push((
                            point(px(text_x), px(card_y + SPACE_1)),
                            20.0,
                            title.clone(),
                        ));
                        visible_labels.push((
                            point(px(text_x), px(card_y + SPACE_1 + 18.0)),
                            16.0,
                            subtitle.clone(),
                        ));
                    }
                    continue;
                }

                // B4. Display math block (`$$ ... $$`) framed container.
                if meta.kind.is_math_block() {
                    let frame_border = if line_dimmed {
                        dimmed_color
                    } else {
                        subtle_border
                    };
                    let math_accent = if line_dimmed {
                        dimmed_color
                    } else {
                        accent_color
                    };
                    let mb_span = markdown.math_block_at_line(line_idx);
                    let is_first = mb_span.is_some_and(|m| m.line_range.start == line_idx);
                    let is_last =
                        mb_span.is_some_and(|m| m.line_range.end.saturating_sub(1) == line_idx);

                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y)),
                            size(px(prose_width), px(para_h)),
                        ),
                        pane_bg,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y)),
                            size(px(2.0), px(para_h)),
                        ),
                        math_accent,
                    ));
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x + prose_width - 1.0), px(screen_y)),
                            size(px(1.0), px(para_h)),
                        ),
                        frame_border,
                    ));
                    if is_first {
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x), px(screen_y)),
                                size(px(prose_width), px(1.0)),
                            ),
                            frame_border,
                        ));
                    }
                    if is_last {
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x), px(screen_y + para_h - 1.0)),
                                size(px(prose_width), px(1.0)),
                            ),
                            frame_border,
                        ));
                    }
                }

                // C. Code blocks (framed with 1px border & language label in Rendered Mode;
                // classic subtle background strip in Raw Mode).
                if meta.kind.is_code_block() {
                    let frame_border = if line_dimmed {
                        dimmed_color
                    } else {
                        subtle_border
                    };
                    if render_markdown {
                        let cb_span = markdown.code_block_at_line(line_idx);
                        let is_first = cb_span.is_some_and(|c| c.line_range.start == line_idx);
                        let is_last =
                            cb_span.is_some_and(|c| c.line_range.end.saturating_sub(1) == line_idx);

                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x), px(screen_y)),
                                size(px(prose_width), px(para_h)),
                            ),
                            code_bg,
                        ));

                        if let RenderedVisual::CodeFenceOpen {
                            label: Some(lang_lbl),
                        } = &entry.rendered_visual
                        {
                            // Subtle top bar tint + bottom hairline under language label.
                            decoration_quads.push((
                                Bounds::new(
                                    point(px(prose_origin_x), px(screen_y)),
                                    size(px(prose_width), px(para_h)),
                                ),
                                overlay_bg,
                            ));
                            decoration_quads.push((
                                Bounds::new(
                                    point(px(prose_origin_x), px(screen_y + para_h - 1.0)),
                                    size(px(prose_width), px(1.0)),
                                ),
                                frame_border,
                            ));
                            visible_labels.push((
                                point(px(prose_origin_x + SPACE_3), px(screen_y + SPACE_1)),
                                para_h - SPACE_1 * 2.0,
                                lang_lbl.clone(),
                            ));
                        }

                        // Left and right 1px code frame borders.
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x), px(screen_y)),
                                size(px(1.0), px(para_h)),
                            ),
                            frame_border,
                        ));
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x + prose_width - 1.0), px(screen_y)),
                                size(px(1.0), px(para_h)),
                            ),
                            frame_border,
                        ));
                        if is_first {
                            decoration_quads.push((
                                Bounds::new(
                                    point(px(prose_origin_x), px(screen_y)),
                                    size(px(prose_width), px(1.0)),
                                ),
                                frame_border,
                            ));
                        }
                        if is_last {
                            decoration_quads.push((
                                Bounds::new(
                                    point(px(prose_origin_x), px(screen_y + para_h - 1.0)),
                                    size(px(prose_width), px(1.0)),
                                ),
                                frame_border,
                            ));
                        }
                    } else {
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x - SPACE_2), px(screen_y)),
                                size(px(prose_width + SPACE_2 * 2.0), px(para_h)),
                            ),
                            code_bg,
                        ));
                    }
                }

                // D. Blockquote & Callout vertical accent bars / card continuation.
                if meta.blockquote_depth > 0 {
                    let callout = markdown.callout_at_line(line_idx);
                    if entry.is_rendered
                        && let Some(c) = callout
                    {
                        let accent_c = if line_dimmed {
                            dimmed_color
                        } else {
                            theme_color(callout_accent_token(&theme, c.kind))
                        };
                        let border_c = if line_dimmed {
                            dimmed_color
                        } else {
                            subtle_border
                        };
                        let is_last = c.line_range.end.saturating_sub(1) == line_idx;
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x), px(screen_y)),
                                size(px(prose_width), px(para_h)),
                            ),
                            pane_bg,
                        ));
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x), px(screen_y)),
                                size(px(3.0), px(para_h)),
                            ),
                            accent_c,
                        ));
                        decoration_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x + prose_width - 1.0), px(screen_y)),
                                size(px(1.0), px(para_h)),
                            ),
                            border_c,
                        ));
                        if is_last {
                            decoration_quads.push((
                                Bounds::new(
                                    point(px(prose_origin_x), px(screen_y + para_h - 1.0)),
                                    size(px(prose_width), px(1.0)),
                                ),
                                border_c,
                            ));
                        }
                    } else {
                        let bar_c = if line_dimmed {
                            dimmed_color
                        } else if let Some(c) = callout {
                            theme_color(callout_accent_token(&theme, c.kind))
                        } else {
                            bq_bar_color
                        };
                        let levels = meta.blockquote_depth.min(4);
                        for d in 0..levels {
                            let bar_x = if entry.is_rendered {
                                prose_origin_x + (d as f32 * SPACE_4) + SPACE_1
                            } else {
                                prose_origin_x - SPACE_2 - (d as f32 * SPACE_2)
                            };
                            if bar_x >= f32::from(bounds.origin.x) + 2.0 {
                                decoration_quads.push((
                                    Bounds::new(
                                        point(px(bar_x), px(screen_y)),
                                        size(px(2.0), px(para_h)),
                                    ),
                                    bar_c,
                                ));
                            }
                        }
                    }
                }

                // D2. Definition list description left guide bar (Rendered Mode).
                if entry.is_rendered && meta.kind == LineKind::DefinitionDesc {
                    let bar_c = if line_dimmed {
                        dimmed_color
                    } else {
                        default_border
                    };
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x + SPACE_1), px(screen_y + 2.0)),
                            size(px(2.0), px((para_h - 4.0).max(4.0))),
                        ),
                        bar_c,
                    ));
                }

                // D3. Subtle H1 & H2 bottom hairline divider (Rendered Mode).
                if entry.is_rendered && matches!(meta.kind.heading_level(), Some(1 | 2)) {
                    let rule_c = if line_dimmed {
                        dimmed_color
                    } else {
                        subtle_border
                    };
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y + para_h - 1.0)),
                            size(px(prose_width), px(1.0)),
                        ),
                        rule_c,
                    ));
                }

                // E. Horizontal rule (only rendered as a divider in Rendered Mode when inactive).
                if matches!(entry.rendered_visual, RenderedVisual::HorizontalRule) {
                    let rule_c = if line_dimmed { dimmed_color } else { hr_color };
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y + (para_h * 0.5).round())),
                            size(px(prose_width), px(1.0)),
                        ),
                        rule_c,
                    ));
                }

                // F. Raw GFM table header underline (only when table is raw-revealed).
                if !entry.is_rendered && meta.kind == LineKind::TableHeader {
                    let border_c = if line_dimmed {
                        dimmed_color
                    } else {
                        table_border_color
                    };
                    decoration_quads.push((
                        Bounds::new(
                            point(px(prose_origin_x), px(screen_y + para_h - 1.0)),
                            size(px(prose_width), px(1.0)),
                        ),
                        border_c,
                    ));
                }

                // G. Drawn 0px task list checkbox on rendered task lines.
                if let Some(cb) = entry.checkbox {
                    let bx = prose_origin_x + cb.x;
                    let by = screen_y + cb.y;
                    let s = cb.size;
                    if cb.checked {
                        let fill_c = if line_dimmed {
                            dimmed_color
                        } else {
                            success_color
                        };
                        decoration_quads.push((
                            Bounds::new(point(px(bx), px(by)), size(px(s), px(s))),
                            fill_c,
                        ));
                        let check_run = TextRun {
                            len: "✓".len(),
                            font: Font {
                                family: resolved_prose_font.bold.clone().into(),
                                features: FontFeatures::default(),
                                fallbacks: None,
                                weight: FontWeight::BOLD,
                                style: FontStyle::Normal,
                            },
                            color: canvas_bg,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let check_fs = (s - 2.0).max(9.0);
                        let shaped_check = window.text_system().shape_line(
                            "✓".into(),
                            px(check_fs),
                            &[check_run],
                            None,
                        );
                        let gx = bx + ((s - f32::from(shaped_check.width)) * 0.5).max(0.0);
                        visible_labels.push((point(px(gx), px(by)), s, shaped_check));
                    } else {
                        let border_c = if line_dimmed {
                            dimmed_color
                        } else {
                            list_marker_color
                        };
                        // Crisp 1px 0px-corner empty checkbox frame.
                        decoration_quads.push((
                            Bounds::new(point(px(bx), px(by)), size(px(s), px(1.0))),
                            border_c,
                        ));
                        decoration_quads.push((
                            Bounds::new(point(px(bx), px(by + s - 1.0)), size(px(s), px(1.0))),
                            border_c,
                        ));
                        decoration_quads.push((
                            Bounds::new(point(px(bx), px(by)), size(px(1.0), px(s))),
                            border_c,
                        ));
                        decoration_quads.push((
                            Bounds::new(point(px(bx + s - 1.0), px(by)), size(px(1.0), px(s))),
                            border_c,
                        ));
                    }
                }
            }

            // Collect sharp 0px highlight for the currently selected comment (if any) on visible lines.
            let mut comment_quads: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
            if let Some(selected_id) = view.selected_comment_id()
                && !visible_lines.is_empty()
                && let Some(comment) = view.comments.get(selected_id)
                && let Some(range) = comment.resolved_range.as_ref()
            {
                let vis_start_byte = view.buffer.line_byte_range(visible_lines.start).start;
                let vis_end_byte = view
                    .buffer
                    .line_byte_range(visible_lines.end.saturating_sub(1))
                    .end;
                if range.start < range.end
                    && range.end > vis_start_byte
                    && range.start < vis_end_byte
                {
                    let color = theme_color(theme.comments.active_anchor);
                    let s_line = view
                        .buffer
                        .byte_to_line(range.start)
                        .max(visible_lines.start);
                    let e_line = view
                        .buffer
                        .byte_to_line(range.end.saturating_sub(1))
                        .min(visible_lines.end.saturating_sub(1));
                    let mut last_owner: Option<usize> = None;
                    for line_idx in s_line..=e_line {
                        let owner = markdown
                            .table_at_line(line_idx)
                            .filter(|t| {
                                view.layout_cache
                                    .entry(t.line_range.start)
                                    .is_some_and(|e| {
                                        matches!(e.rendered_visual, RenderedVisual::Table(_))
                                    })
                            })
                            .map(|t| t.line_range.start)
                            .unwrap_or(line_idx);
                        if last_owner == Some(owner) {
                            continue;
                        }
                        last_owner = Some(owner);
                        let para_screen_y = doc_screen_top_y + view.layout_cache.line_top_y(owner);
                        for (rx, ry, rw, rh) in view.layout_cache.selection_rects_for_line(
                            owner,
                            &view.buffer,
                            range.clone(),
                        ) {
                            comment_quads.push((
                                Bounds::new(
                                    point(px(prose_origin_x + rx), px(para_screen_y + ry)),
                                    size(px(rw), px(rh)),
                                ),
                                color,
                            ));
                        }
                    }
                }
            }

            // Collect sharp 0px search match highlights for visible lines only.
            let mut search_quads: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
            let search_ranges = view.vim.search_highlight_ranges(&view.buffer);
            if !search_ranges.is_empty() && !visible_lines.is_empty() {
                let vis_start_byte = view.buffer.line_byte_range(visible_lines.start).start;
                let vis_end_byte = view
                    .buffer
                    .line_byte_range(visible_lines.end.saturating_sub(1))
                    .end;
                let match_bg = theme_color(theme.comments.anchor_highlight);
                let active_match_bg = theme_color(theme.comments.active_anchor);

                let first_idx = search_ranges.partition_point(|r| r.end <= vis_start_byte);
                for range in &search_ranges[first_idx..] {
                    if range.start >= vis_end_byte {
                        break;
                    }
                    let is_active = cursor_offset >= range.start && cursor_offset < range.end;
                    let color = if is_active { active_match_bg } else { match_bg };
                    let s_line = view
                        .buffer
                        .byte_to_line(range.start)
                        .max(visible_lines.start);
                    let e_line = view
                        .buffer
                        .byte_to_line(range.end.saturating_sub(1))
                        .min(visible_lines.end.saturating_sub(1));
                    let mut last_owner: Option<usize> = None;
                    for line_idx in s_line..=e_line {
                        let owner = markdown
                            .table_at_line(line_idx)
                            .filter(|t| {
                                view.layout_cache
                                    .entry(t.line_range.start)
                                    .is_some_and(|e| {
                                        matches!(e.rendered_visual, RenderedVisual::Table(_))
                                    })
                            })
                            .map(|t| t.line_range.start)
                            .unwrap_or(line_idx);
                        if last_owner == Some(owner) {
                            continue;
                        }
                        last_owner = Some(owner);
                        let para_screen_y = doc_screen_top_y + view.layout_cache.line_top_y(owner);
                        for (rx, ry, rw, rh) in view.layout_cache.selection_rects_for_line(
                            owner,
                            &view.buffer,
                            range.clone(),
                        ) {
                            search_quads.push((
                                Bounds::new(
                                    point(px(prose_origin_x + rx), px(para_screen_y + ry)),
                                    size(px(rw), px(rh)),
                                ),
                                color,
                            ));
                        }
                    }
                }
            }

            // Paint optional sharp 0px highlight for the currently focused Proof diagnostic
            // (when browsing the Proof tab or when the `z=` quick-fix overlay is open).
            if let Some(proof_range) = view.active_proof_highlight()
                && !proof_range.is_empty()
                && !visible_lines.is_empty()
            {
                let highlight_bg = theme_color(theme.surfaces.active);
                let s_line = view
                    .buffer
                    .byte_to_line(proof_range.start)
                    .max(visible_lines.start);
                let e_line = view
                    .buffer
                    .byte_to_line(proof_range.end.saturating_sub(1))
                    .min(visible_lines.end.saturating_sub(1));
                for line_idx in s_line..=e_line {
                    let para_screen_y = doc_screen_top_y + view.layout_cache.line_top_y(line_idx);
                    for (rx, ry, rw, rh) in view.layout_cache.selection_rects_for_line(
                        line_idx,
                        &view.buffer,
                        proof_range.clone(),
                    ) {
                        search_quads.push((
                            Bounds::new(
                                point(px(prose_origin_x + rx), px(para_screen_y + ry)),
                                size(px(rw), px(rh)),
                            ),
                            highlight_bg,
                        ));
                    }
                }
            }

            // Collect sharp-cornered Visual Char/Line/Block selection quads for visible lines.
            let mut selection_quads = Vec::new();
            match visual_paint {
                VisualSelectionPaint::None => {}
                VisualSelectionPaint::Range(sel_range) => {
                    if !sel_range.is_empty() {
                        for line_idx in visible_lines.clone() {
                            let para_screen_y =
                                doc_screen_top_y + view.layout_cache.line_top_y(line_idx);
                            for (rx, ry, rw, rh) in view.layout_cache.selection_rects_for_line(
                                line_idx,
                                &view.buffer,
                                sel_range.clone(),
                            ) {
                                selection_quads.push(Bounds::new(
                                    point(px(prose_origin_x + rx), px(para_screen_y + ry)),
                                    size(px(rw), px(rh)),
                                ));
                            }
                        }
                    }
                }
                VisualSelectionPaint::Block(line_ranges) => {
                    for (line_idx, range) in line_ranges {
                        if !visible_lines.contains(&line_idx) || range.is_empty() {
                            continue;
                        }
                        let para_screen_y =
                            doc_screen_top_y + view.layout_cache.line_top_y(line_idx);
                        for (rx, ry, rw, rh) in view.layout_cache.selection_rects_for_line(
                            line_idx,
                            &view.buffer,
                            range,
                        ) {
                            selection_quads.push(Bounds::new(
                                point(px(prose_origin_x + rx), px(para_screen_y + ry)),
                                size(px(rw), px(rh)),
                            ));
                        }
                    }
                }
            }

            // Build mode-aware cursor (Block / Bar / Underline / HalfBlock).
            let cursor_screen_y = doc_screen_top_y + cursor_cell.doc_y;
            let cursor_paint = if cursor_screen_y + cursor_cell.height >= f32::from(bounds.origin.y)
                && cursor_screen_y <= f32::from(bounds.origin.y) + vp_h
            {
                let vim_mode = view.vim.mode();
                let shape = view.vim.cursor_shape();
                let color = match vim_mode {
                    VimMode::Insert => theme_color(theme.cursor.insert),
                    VimMode::Visual(_) => theme_color(theme.cursor.visual),
                    VimMode::Replace => theme_color(theme.cursor.replace),
                    VimMode::Normal
                    | VimMode::CommandLine
                    | VimMode::Search(_)
                    | VimMode::ConfirmSubstitute => theme_color(theme.cursor.normal),
                };

                let cx_pos = prose_origin_x + cursor_cell.x;
                let (rect, block_glyph) = match shape {
                    CursorShape::Bar => (
                        Bounds::new(
                            point(px(cx_pos), px(cursor_screen_y)),
                            size(px(2.0), px(cursor_cell.height)),
                        ),
                        None,
                    ),
                    CursorShape::Underline => {
                        let h = 3.0f32;
                        (
                            Bounds::new(
                                point(px(cx_pos), px(cursor_screen_y + cursor_cell.height - h)),
                                size(px(cursor_cell.width), px(h)),
                            ),
                            None,
                        )
                    }
                    CursorShape::HalfBlock => {
                        let h = (cursor_cell.height * 0.5).round().max(4.0);
                        (
                            Bounds::new(
                                point(px(cx_pos), px(cursor_screen_y + cursor_cell.height - h)),
                                size(px(cursor_cell.width), px(h)),
                            ),
                            None,
                        )
                    }
                    CursorShape::Block => {
                        let rect = Bounds::new(
                            point(px(cx_pos), px(cursor_screen_y)),
                            size(px(cursor_cell.width), px(cursor_cell.height)),
                        );
                        let glyph_paint = cursor_cell.glyph.as_ref().map(|g| {
                            let family = if cursor_cell.uses_mono {
                                resolved_mono_font.regular.clone()
                            } else {
                                resolved_prose_font.regular.clone()
                            };
                            let run = TextRun {
                                len: g.len(),
                                font: Font {
                                    family: family.into(),
                                    features: FontFeatures::default(),
                                    fallbacks: None,
                                    weight: FontWeight::NORMAL,
                                    style: FontStyle::Normal,
                                },
                                color: theme_color(theme.surfaces.canvas),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped = window.text_system().shape_line(
                                g.clone().into(),
                                px(cursor_cell.font_size_px),
                                &[run],
                                None,
                            );
                            (
                                point(px(cx_pos), px(cursor_screen_y)),
                                cursor_cell.height,
                                shaped,
                            )
                        });
                        (rect, glyph_paint)
                    }
                };

                Some(CursorPaint {
                    rect,
                    color,
                    block_glyph,
                })
            } else {
                None
            };

            let mut visible_wrapped = Vec::with_capacity(visible_lines.len());
            for line_idx in visible_lines {
                if let Some(entry) = view.layout_cache.entry(line_idx)
                    && let Some(wrapped) = &entry.shaped
                {
                    let screen_y = doc_screen_top_y + view.layout_cache.line_top_y(line_idx);
                    visible_wrapped.push(VisibleLinePaint {
                        origin_x: prose_origin_x - entry.outdent_px + entry.indent_px,
                        screen_y,
                        line_height_px: entry.line_height_px,
                        wrapped: wrapped.clone(),
                    });
                }
            }

            EditorCanvasPrepaint {
                visible_lines: visible_wrapped,
                visible_table_cells,
                visible_labels,
                decoration_quads,
                visible_images,
                comment_quads,
                search_quads,
                selection_quads,
                cursor_paint,
                focus_handle,
                focused,
            }
        })
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Register native macOS text input / IME handler during paint (GPUI requirement).
        window.handle_input(
            &prepaint.focus_handle,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        let theme = cx.global::<AppTheme>().0.clone();

        // 1. Paint canvas background (0px corners).
        window.paint_quad(fill(bounds, theme_color(theme.surfaces.canvas)));

        // 2. Paint block-level Markdown decorations (code blocks, blockquotes, HRs, tables, checkboxes).
        for (quad_bounds, color) in &prepaint.decoration_quads {
            window.paint_quad(fill(*quad_bounds, *color));
        }

        // 2a. Paint decoded image previews inside standalone image cards (after card frames).
        for (image_bounds, image, dimmed) in &prepaint.visible_images {
            let _ = window.paint_image(
                *image_bounds,
                Corners::all(px(0.0)),
                image.clone(),
                0,
                *dimmed,
            );
        }

        // 2b. Paint subtle themed comment anchor highlights behind prose (0px corners).
        for (quad_bounds, color) in &prepaint.comment_quads {
            window.paint_quad(fill(*quad_bounds, *color));
        }

        // 3. Paint search match highlights behind prose (0px corners).
        for (quad_bounds, color) in &prepaint.search_quads {
            window.paint_quad(fill(*quad_bounds, *color));
        }

        // 4. Paint selection highlights behind prose (0px corners).
        let sel_color = theme_color(theme.surfaces.selection);
        for quad_bounds in &prepaint.selection_quads {
            window.paint_quad(fill(*quad_bounds, sel_color));
        }

        // 5. Paint visible shaped Markdown paragraphs (raw & rendered).
        for line in &prepaint.visible_lines {
            let origin = point(px(line.origin_x), px(line.screen_y));
            let _ = line.wrapped.paint(
                origin,
                px(line.line_height_px),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }

        // 5b. Paint Zed-style rendered GFM table cell text with per-column alignment.
        for cell in &prepaint.visible_table_cells {
            let _ = cell.wrapped.paint(
                cell.origin,
                px(cell.line_height_px),
                cell.align,
                Some(cell.bounds),
                window,
                cx,
            );
        }

        // 5c. Paint rendered UI labels (code block language badges, collapsed frontmatter summary, checkmarks).
        for (origin, line_height, shaped) in &prepaint.visible_labels {
            let _ = shaped.paint(*origin, px(*line_height), window, cx);
        }

        // 6. Paint sharp 0px mode-aware cursor when focused.
        if prepaint.focused
            && let Some(cursor) = &prepaint.cursor_paint
        {
            window.paint_quad(fill(cursor.rect, cursor.color));
            if let Some((origin, line_height, glyph)) = &cursor.block_glyph {
                let _ = glyph.paint(*origin, px(*line_height), window, cx);
            }
        }
    }
}
