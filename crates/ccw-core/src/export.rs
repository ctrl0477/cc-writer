//! Pure-Rust Markdown to DOCX (Office Open XML) exporter.
//!
//! Converts CommonMark + GFM + Extended Markdown (with leading YAML frontmatter
//! stripped) into a standards-compliant `.docx` ZIP archive without external
//! binaries or GPUI dependencies.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::markdown::scan_frontmatter;
use crate::vault::{is_remote_image_url, resolve_local_image};

/// Options controlling DOCX export behavior.
#[derive(Debug, Clone, Default)]
pub struct DocxExportOptions {
    /// Optional explicit document title for `docProps/core.xml`.
    /// When `None`, falls back to YAML frontmatter `title:` if present.
    pub title: Option<String>,
    /// Folder of the note being exported. Relative image paths are tried here first.
    pub base_dir: Option<PathBuf>,
    /// Root of the vault containing the note. Relative image paths fall back to here.
    pub vault_root: Option<PathBuf>,
}

/// Errors that can occur during DOCX export.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
}

/// Resolve a user-supplied `:export <path>` argument into a destination `.docx` path.
///
/// - Expands a leading `~` or `~/` to the user's home directory.
/// - Resolves relative paths against `current_doc_path`'s parent directory, or `default_dir`.
/// - If the resolved path is an existing directory, places `<stem>.docx` inside it.
/// - Appends `.docx` if the file name does not already end with `.docx` (case-insensitive).
pub fn resolve_export_path(
    raw_arg: &str,
    current_doc_path: Option<&Path>,
    default_dir: &Path,
) -> PathBuf {
    let trimmed = raw_arg.trim();
    let expanded = expand_tilde(trimmed);
    let mut path = if expanded.is_absolute() {
        expanded
    } else {
        let base = current_doc_path
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(default_dir);
        base.join(expanded)
    };

    if path.is_dir() || trimmed.ends_with('/') {
        let stem = suggested_export_stem(current_doc_path);
        path = path.join(format!("{stem}.docx"));
    } else {
        let has_docx_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("docx"));
        if !has_docx_ext {
            let mut os = path.into_os_string();
            os.push(".docx");
            path = PathBuf::from(os);
        }
    }

    path
}

/// Suggest a default `.docx` filename for the current document (e.g. `notes.docx` or `Untitled.docx`).
pub fn suggested_export_filename(current_doc_path: Option<&Path>) -> String {
    format!("{}.docx", suggested_export_stem(current_doc_path))
}

fn suggested_export_stem(current_doc_path: Option<&Path>) -> String {
    current_doc_path
        .and_then(Path::file_stem)
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Untitled")
        .to_string()
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

/// Export Markdown source directly to a `.docx` file on disk.
pub fn export_markdown_to_docx(
    markdown: &str,
    output_path: &Path,
    options: &DocxExportOptions,
) -> Result<(), ExportError> {
    let mut opts = options.clone();
    if opts.title.is_none()
        && let Some(stem) = output_path.file_stem().and_then(|s| s.to_str())
        && !stem.is_empty()
    {
        // Frontmatter title still takes precedence over output filename stem if present.
        let fm_title = extract_frontmatter_title(markdown);
        opts.title = fm_title.or_else(|| Some(stem.to_string()));
    }

    let bytes = markdown_to_docx_bytes(markdown, &opts)?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(output_path, bytes)?;
    Ok(())
}

/// Render Markdown source into an in-memory `.docx` ZIP archive.
pub fn markdown_to_docx_bytes(
    markdown: &str,
    options: &DocxExportOptions,
) -> Result<Vec<u8>, ExportError> {
    let frontmatter = scan_frontmatter(markdown);
    let fm_title = frontmatter
        .as_ref()
        .and_then(|fm| extract_yaml_title(&markdown[fm.byte_range.clone()]));
    let doc_title = options
        .title
        .clone()
        .or(fm_title)
        .unwrap_or_else(|| "Untitled".to_string());

    let body = match frontmatter {
        Some(fm) => &markdown[fm.byte_range.end..],
        None => markdown,
    };

    let mut builder = DocxBuilder::new(options.base_dir.clone(), options.vault_root.clone());
    builder.parse_markdown(body);
    builder.finish(&doc_title)
}

fn extract_frontmatter_title(markdown: &str) -> Option<String> {
    let fm = scan_frontmatter(markdown)?;
    extract_yaml_title(&markdown[fm.byte_range])
}

fn extract_yaml_title(fm_block: &str) -> Option<String> {
    for line in fm_block.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("title:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Internal OOXML IR & Builder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct RunStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    underline: bool,
    code: bool,
    highlight: bool,
    superscript: bool,
    subscript: bool,
    color: Option<&'static str>,
}

#[derive(Debug, Clone)]
enum InlineNode {
    Text {
        text: String,
        style: RunStyle,
    },
    LineBreak,
    Hyperlink {
        rel_id: String,
        runs: Vec<InlineNode>,
    },
    FootnoteRef {
        id: u32,
    },
    Image {
        rel_id: String,
        doc_pr_id: u32,
        name: String,
        alt: String,
        width_emu: u64,
        height_emu: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParaAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
struct Paragraph {
    style_id: Option<&'static str>,
    align: Option<ParaAlign>,
    list_num_id: Option<u32>,
    list_level: Option<u32>,
    indent_left_dxa: Option<u32>,
    space_before_dxa: Option<u32>,
    space_after_dxa: Option<u32>,
    shading_fill: Option<&'static str>,
    left_border_color: Option<&'static str>,
    bottom_border_color: Option<&'static str>,
    keep_next: bool,
    keep_lines: bool,
    inlines: Vec<InlineNode>,
}

impl Paragraph {
    fn normal() -> Self {
        Self {
            style_id: None,
            align: None,
            list_num_id: None,
            list_level: None,
            indent_left_dxa: None,
            space_before_dxa: None,
            space_after_dxa: None,
            shading_fill: None,
            left_border_color: None,
            bottom_border_color: None,
            keep_next: false,
            keep_lines: false,
            inlines: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct TableCellData {
    inlines: Vec<InlineNode>,
}

#[derive(Debug, Clone)]
struct TableRowData {
    is_header: bool,
    cells: Vec<TableCellData>,
}

#[derive(Debug, Clone)]
struct TableData {
    alignments: Vec<Alignment>,
    rows: Vec<TableRowData>,
}

#[derive(Debug, Clone)]
enum BlockNode {
    Paragraph(Paragraph),
    Table(TableData),
}

#[derive(Debug, Clone, Copy)]
struct ListLevel {
    num_id: u32,
}

#[derive(Debug, Clone)]
struct EmbeddedImage {
    rel_id: String,
    target: String,
    ext: &'static str,
    bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
struct ExternalLink {
    rel_id: String,
    url: String,
}

#[derive(Debug, Clone)]
struct OrderedListOverride {
    num_id: u32,
    start: u64,
}

#[derive(Debug, Clone)]
struct LinkCapture {
    url: String,
    runs: Vec<InlineNode>,
}

#[derive(Debug, Clone)]
struct ImageCapture {
    url: String,
    alt: String,
    title: String,
}

/// Rel id, media part name, and display size (EMU) of an image already added to the package.
#[derive(Clone)]
struct EmbeddedImageRef {
    rel_id: String,
    name: String,
    width_emu: u64,
    height_emu: u64,
}

/// Why a Markdown image could not be embedded. Each case becomes a placeholder in the text.
enum ImageProblem {
    /// `http(s)://`, `data:`, or protocol-relative URL. Never fetched.
    Remote,
    /// No candidate file exists in the note folder or vault root.
    Missing,
    /// File exists but is not a PNG, JPEG, GIF, or BMP that Word can embed.
    Unsupported,
}

#[derive(Debug, Clone, Copy)]
struct CalloutStyle {
    label: &'static str,
    accent_hex: &'static str,
    bg_hex: &'static str,
}

fn callout_style(kind: BlockQuoteKind) -> CalloutStyle {
    match kind {
        BlockQuoteKind::Note => CalloutStyle {
            label: "NOTE",
            accent_hex: "2563EB",
            bg_hex: "EFF6FF",
        },
        BlockQuoteKind::Tip => CalloutStyle {
            label: "TIP",
            accent_hex: "16A34A",
            bg_hex: "F0FDF4",
        },
        BlockQuoteKind::Important => CalloutStyle {
            label: "IMPORTANT",
            accent_hex: "7C3AED",
            bg_hex: "F5F3FF",
        },
        BlockQuoteKind::Warning => CalloutStyle {
            label: "WARNING",
            accent_hex: "D97706",
            bg_hex: "FFFBEB",
        },
        BlockQuoteKind::Caution => CalloutStyle {
            label: "CAUTION",
            accent_hex: "DC2626",
            bg_hex: "FEF2F2",
        },
    }
}

struct DocxBuilder {
    base_dir: Option<PathBuf>,
    vault_root: Option<PathBuf>,
    blocks: Vec<BlockNode>,
    current_para: Option<Paragraph>,
    run_style: RunStyle,

    // Relationships & media
    next_rel_num: u32,
    external_links: Vec<ExternalLink>,
    images: Vec<EmbeddedImage>,
    /// Canonical file path -> already embedded media, so repeated references share one part.
    embedded_by_path: HashMap<PathBuf, EmbeddedImageRef>,
    next_doc_pr_id: u32,

    // Numbering
    list_stack: Vec<ListLevel>,
    ordered_overrides: Vec<OrderedListOverride>,
    next_ordered_num_id: u32,
    pending_list_item: bool,
    pending_task_marker: Option<bool>,

    // Blockquotes / callouts
    blockquote_depth: usize,
    active_callout: Option<CalloutStyle>,

    // Code block capture
    in_code_block: bool,
    code_block_lang: Option<String>,
    code_block_buf: String,

    // Link & image capture
    link_capture: Option<LinkCapture>,
    image_capture: Option<ImageCapture>,

    // Table capture
    active_table: Option<TableData>,
    in_table_head: bool,
    active_row: Option<TableRowData>,
    active_cell: Option<Vec<InlineNode>>,

    // Definition lists
    in_def_title: bool,
    in_def_body: bool,

    // Footnotes
    footnote_ids: HashMap<String, u32>,
    next_footnote_id: u32,
    footnote_defs: HashMap<u32, Vec<Paragraph>>,
    active_footnote_id: Option<u32>,
    active_footnote_paras: Vec<Paragraph>,
}

impl DocxBuilder {
    fn new(base_dir: Option<PathBuf>, vault_root: Option<PathBuf>) -> Self {
        Self {
            base_dir,
            vault_root,
            embedded_by_path: HashMap::new(),
            blocks: Vec::new(),
            current_para: None,
            run_style: RunStyle::default(),
            // rId1 = styles.xml, rId2 = numbering.xml, rId3 = footnotes.xml (reserved)
            next_rel_num: 4,
            external_links: Vec::new(),
            images: Vec::new(),
            next_doc_pr_id: 1,
            list_stack: Vec::new(),
            ordered_overrides: Vec::new(),
            next_ordered_num_id: 2,
            pending_list_item: false,
            pending_task_marker: None,
            blockquote_depth: 0,
            active_callout: None,
            in_code_block: false,
            code_block_lang: None,
            code_block_buf: String::new(),
            link_capture: None,
            image_capture: None,
            active_table: None,
            in_table_head: false,
            active_row: None,
            active_cell: None,
            in_def_title: false,
            in_def_body: false,
            footnote_ids: HashMap::new(),
            next_footnote_id: 1,
            footnote_defs: HashMap::new(),
            active_footnote_id: None,
            active_footnote_paras: Vec::new(),
        }
    }

    fn alloc_rel_id(&mut self) -> String {
        let id = format!("rId{}", self.next_rel_num);
        self.next_rel_num += 1;
        id
    }

    fn get_or_alloc_footnote_id(&mut self, label: &str) -> u32 {
        if let Some(&id) = self.footnote_ids.get(label) {
            return id;
        }
        let id = self.next_footnote_id;
        self.next_footnote_id += 1;
        self.footnote_ids.insert(label.to_string(), id);
        id
    }

    fn parse_markdown(&mut self, body: &str) {
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_MATH
            | Options::ENABLE_SUPERSCRIPT
            | Options::ENABLE_SUBSCRIPT
            | Options::ENABLE_DEFINITION_LIST
            | Options::ENABLE_WIKILINKS;

        let parser = Parser::new_ext(body, options);
        for event in parser {
            self.handle_event(event);
        }
        self.flush_current_para();
    }

    fn handle_event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.handle_start(tag),
            Event::End(tag) => self.handle_end(tag),
            Event::Text(text) => {
                if self.in_code_block {
                    self.code_block_buf.push_str(&text);
                } else if let Some(img) = &mut self.image_capture {
                    img.alt.push_str(&text);
                } else {
                    self.push_text_with_highlights(&text);
                }
            }
            Event::Code(code) => {
                if let Some(img) = &mut self.image_capture {
                    img.alt.push_str(&code);
                } else {
                    let mut style = self.run_style.clone();
                    style.code = true;
                    self.push_inline(InlineNode::Text {
                        text: code.into_string(),
                        style,
                    });
                }
            }
            Event::InlineMath(math) => {
                let mut style = self.run_style.clone();
                style.italic = true;
                style.code = true;
                self.push_inline(InlineNode::Text {
                    text: math.into_string(),
                    style,
                });
            }
            Event::DisplayMath(math) => {
                self.flush_current_para();
                let mut para = Paragraph::normal();
                para.align = Some(ParaAlign::Center);
                para.space_before_dxa = Some(120);
                para.space_after_dxa = Some(120);
                para.inlines.push(InlineNode::Text {
                    text: math.trim().to_string(),
                    style: RunStyle {
                        italic: true,
                        code: true,
                        ..RunStyle::default()
                    },
                });
                self.emit_paragraph(para);
            }
            Event::SoftBreak => {
                if self.in_code_block {
                    self.code_block_buf.push('\n');
                } else if let Some(img) = &mut self.image_capture {
                    img.alt.push(' ');
                } else {
                    self.push_inline(InlineNode::Text {
                        text: " ".to_string(),
                        style: self.run_style.clone(),
                    });
                }
            }
            Event::HardBreak => {
                if self.in_code_block {
                    self.code_block_buf.push('\n');
                } else {
                    self.push_inline(InlineNode::LineBreak);
                }
            }
            Event::Rule => {
                self.flush_current_para();
                let mut para = Paragraph::normal();
                para.bottom_border_color = Some("D1D5DB");
                para.space_before_dxa = Some(120);
                para.space_after_dxa = Some(160);
                self.emit_paragraph(para);
            }
            Event::TaskListMarker(checked) => {
                self.pending_task_marker = Some(checked);
            }
            Event::FootnoteReference(label) => {
                let id = self.get_or_alloc_footnote_id(&label);
                self.push_inline(InlineNode::FootnoteRef { id });
            }
            Event::InlineHtml(html) => {
                self.handle_inline_html(&html);
            }
            Event::Html(_) => {}
        }
    }

    fn handle_inline_html(&mut self, html: &str) {
        let tag = html.trim().to_ascii_lowercase();
        match tag.as_str() {
            "<mark>" => self.run_style.highlight = true,
            "</mark>" => self.run_style.highlight = false,
            "<u>" => self.run_style.underline = true,
            "</u>" => self.run_style.underline = false,
            "<kbd>" => self.run_style.code = true,
            "</kbd>" => self.run_style.code = false,
            "<sup>" => self.run_style.superscript = true,
            "</sup>" => self.run_style.superscript = false,
            "<sub>" => self.run_style.subscript = true,
            "</sub>" => self.run_style.subscript = false,
            "<br>" | "<br/>" | "<br />" => self.push_inline(InlineNode::LineBreak),
            _ => {}
        }
    }

    fn handle_start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => {
                self.flush_current_para();
                let mut para = Paragraph::normal();
                para.style_id = Some(match level {
                    HeadingLevel::H1 => "Heading1",
                    HeadingLevel::H2 => "Heading2",
                    HeadingLevel::H3 => "Heading3",
                    HeadingLevel::H4 => "Heading4",
                    HeadingLevel::H5 => "Heading5",
                    HeadingLevel::H6 => "Heading6",
                });
                para.keep_next = true;
                self.current_para = Some(para);
            }
            Tag::Paragraph => {
                self.flush_current_para();
                let para = self.new_contextual_paragraph();
                self.current_para = Some(para);
            }
            Tag::BlockQuote(kind) => {
                self.flush_current_para();
                self.blockquote_depth += 1;
                if let Some(k) = kind {
                    let cs = callout_style(k);
                    self.active_callout = Some(cs);
                    let mut header = Paragraph::normal();
                    header.left_border_color = Some(cs.accent_hex);
                    header.shading_fill = Some(cs.bg_hex);
                    header.indent_left_dxa = Some(240);
                    header.space_before_dxa = Some(120);
                    header.space_after_dxa = Some(40);
                    header.keep_next = true;
                    header.inlines.push(InlineNode::Text {
                        text: cs.label.to_string(),
                        style: RunStyle {
                            bold: true,
                            color: Some(cs.accent_hex),
                            ..RunStyle::default()
                        },
                    });
                    self.emit_paragraph(header);
                }
            }
            Tag::CodeBlock(kind) => {
                self.flush_current_para();
                self.in_code_block = true;
                self.code_block_buf.clear();
                self.code_block_lang = match kind {
                    CodeBlockKind::Fenced(lang) => {
                        let first = lang.split_whitespace().next().unwrap_or("").trim();
                        if first.is_empty() {
                            None
                        } else {
                            Some(first.to_string())
                        }
                    }
                    CodeBlockKind::Indented => None,
                };
            }
            Tag::List(start_opt) => {
                self.flush_current_para();
                let num_id = match start_opt {
                    Some(start) => {
                        let id = self.next_ordered_num_id;
                        self.next_ordered_num_id += 1;
                        self.ordered_overrides
                            .push(OrderedListOverride { num_id: id, start });
                        id
                    }
                    None => 1,
                };
                self.list_stack.push(ListLevel { num_id });
            }
            Tag::Item => {
                self.flush_current_para();
                self.pending_list_item = true;
                self.pending_task_marker = None;
            }
            Tag::Table(alignments) => {
                self.flush_current_para();
                self.active_table = Some(TableData {
                    alignments,
                    rows: Vec::new(),
                });
            }
            Tag::TableHead => {
                self.in_table_head = true;
                self.active_row = Some(TableRowData {
                    is_header: true,
                    cells: Vec::new(),
                });
            }
            Tag::TableRow => {
                self.active_row = Some(TableRowData {
                    is_header: self.in_table_head,
                    cells: Vec::new(),
                });
            }
            Tag::TableCell => {
                self.active_cell = Some(Vec::new());
            }
            Tag::Strong => self.run_style.bold = true,
            Tag::Emphasis => self.run_style.italic = true,
            Tag::Strikethrough => self.run_style.strike = true,
            Tag::Superscript => self.run_style.superscript = true,
            Tag::Subscript => self.run_style.subscript = true,
            Tag::Link { dest_url, .. } => {
                self.link_capture = Some(LinkCapture {
                    url: dest_url.into_string(),
                    runs: Vec::new(),
                });
            }
            Tag::Image {
                dest_url, title, ..
            } => {
                self.image_capture = Some(ImageCapture {
                    url: dest_url.into_string(),
                    alt: String::new(),
                    title: title.into_string(),
                });
            }
            Tag::FootnoteDefinition(label) => {
                self.flush_current_para();
                let id = self.get_or_alloc_footnote_id(&label);
                self.active_footnote_id = Some(id);
                self.active_footnote_paras.clear();
            }
            Tag::DefinitionList => {
                self.flush_current_para();
            }
            Tag::DefinitionListTitle => {
                self.flush_current_para();
                self.in_def_title = true;
                let mut para = Paragraph::normal();
                para.keep_next = true;
                para.space_after_dxa = Some(40);
                self.current_para = Some(para);
            }
            Tag::DefinitionListDefinition => {
                self.flush_current_para();
                self.in_def_body = true;
                let mut para = Paragraph::normal();
                para.indent_left_dxa = Some(360);
                self.current_para = Some(para);
            }
            Tag::HtmlBlock | Tag::MetadataBlock(_) => {}
        }
    }

    fn handle_end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Heading(_) | TagEnd::Paragraph => {
                self.flush_current_para();
            }
            TagEnd::BlockQuote(_) => {
                self.flush_current_para();
                self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
                if self.blockquote_depth == 0 {
                    self.active_callout = None;
                }
            }
            TagEnd::CodeBlock => {
                self.in_code_block = false;
                let raw = std::mem::take(&mut self.code_block_buf);
                let lang = self.code_block_lang.take();
                let trimmed = raw.strip_suffix('\n').unwrap_or(&raw);

                if let Some(lang_label) = lang {
                    let mut hdr = Paragraph::normal();
                    hdr.style_id = Some("CodeBlock");
                    hdr.shading_fill = Some("ECEFF4");
                    hdr.left_border_color = Some("9CA3AF");
                    hdr.space_before_dxa = Some(100);
                    hdr.space_after_dxa = Some(0);
                    hdr.keep_next = true;
                    hdr.inlines.push(InlineNode::Text {
                        text: lang_label,
                        style: RunStyle {
                            bold: true,
                            code: true,
                            color: Some("6B7280"),
                            ..RunStyle::default()
                        },
                    });
                    self.emit_paragraph(hdr);
                }

                let mut para = Paragraph::normal();
                para.style_id = Some("CodeBlock");
                para.shading_fill = Some("F5F6F8");
                para.left_border_color = Some("D1D5DB");
                para.space_before_dxa = Some(0);
                para.space_after_dxa = Some(140);
                para.keep_lines = true;

                let lines: Vec<&str> = trimmed.split('\n').collect();
                for (i, line) in lines.iter().enumerate() {
                    if i > 0 {
                        para.inlines.push(InlineNode::LineBreak);
                    }
                    para.inlines.push(InlineNode::Text {
                        text: (*line).to_string(),
                        style: RunStyle::default(),
                    });
                }
                self.emit_paragraph(para);
            }
            TagEnd::List(_) => {
                self.flush_current_para();
                self.list_stack.pop();
            }
            TagEnd::Item => {
                self.flush_current_para();
                self.pending_list_item = false;
                self.pending_task_marker = None;
            }
            TagEnd::TableCell => {
                if let Some(cell_inlines) = self.active_cell.take()
                    && let Some(row) = &mut self.active_row
                {
                    row.cells.push(TableCellData {
                        inlines: cell_inlines,
                    });
                }
            }
            TagEnd::TableHead => {
                self.in_table_head = false;
                if let Some(row) = self.active_row.take()
                    && !row.cells.is_empty()
                    && let Some(tbl) = &mut self.active_table
                {
                    tbl.rows.push(row);
                }
            }
            TagEnd::TableRow => {
                if let Some(row) = self.active_row.take()
                    && let Some(tbl) = &mut self.active_table
                {
                    tbl.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(tbl) = self.active_table.take()
                    && !tbl.rows.is_empty()
                {
                    self.blocks.push(BlockNode::Table(tbl));
                }
            }
            TagEnd::Strong => self.run_style.bold = false,
            TagEnd::Emphasis => self.run_style.italic = false,
            TagEnd::Strikethrough => self.run_style.strike = false,
            TagEnd::Superscript => self.run_style.superscript = false,
            TagEnd::Subscript => self.run_style.subscript = false,
            TagEnd::Link => {
                if let Some(cap) = self.link_capture.take() {
                    let is_external = cap.url.starts_with("http://")
                        || cap.url.starts_with("https://")
                        || cap.url.starts_with("mailto:");
                    if is_external {
                        let rel_id = self.alloc_rel_id();
                        self.external_links.push(ExternalLink {
                            rel_id: rel_id.clone(),
                            url: cap.url,
                        });
                        let runs = if cap.runs.is_empty() {
                            vec![InlineNode::Text {
                                text: self.external_links.last().unwrap().url.clone(),
                                style: self.run_style.clone(),
                            }]
                        } else {
                            cap.runs
                        };
                        self.push_inline(InlineNode::Hyperlink { rel_id, runs });
                    } else {
                        for node in cap.runs {
                            self.push_inline(node);
                        }
                    }
                }
            }
            TagEnd::Image => {
                if let Some(img) = self.image_capture.take() {
                    self.emit_image(img);
                }
            }
            TagEnd::FootnoteDefinition => {
                self.flush_current_para();
                if let Some(id) = self.active_footnote_id.take() {
                    let paras = std::mem::take(&mut self.active_footnote_paras);
                    self.footnote_defs.insert(id, paras);
                }
            }
            TagEnd::DefinitionListTitle => {
                self.flush_current_para();
                self.in_def_title = false;
            }
            TagEnd::DefinitionListDefinition => {
                self.flush_current_para();
                self.in_def_body = false;
            }
            TagEnd::DefinitionList | TagEnd::HtmlBlock | TagEnd::MetadataBlock(_) => {}
        }
    }

    fn new_contextual_paragraph(&mut self) -> Paragraph {
        let mut para = Paragraph::normal();

        if self.active_footnote_id.is_some() {
            para.style_id = Some("FootnoteText");
            return para;
        }

        if let Some(cs) = self.active_callout {
            para.left_border_color = Some(cs.accent_hex);
            para.shading_fill = Some(cs.bg_hex);
            para.indent_left_dxa = Some(240);
            para.space_after_dxa = Some(80);
        } else if self.blockquote_depth > 0 {
            para.style_id = Some("Quote");
            para.indent_left_dxa = Some(360 * self.blockquote_depth as u32);
            para.left_border_color = Some("9CA3AF");
        }

        if self.pending_list_item && !self.list_stack.is_empty() {
            let level = (self.list_stack.len() - 1).min(8) as u32;
            if let Some(checked) = self.pending_task_marker.take() {
                para.indent_left_dxa = Some(360 * (level + 1));
                let glyph = if checked { "☑ " } else { "☐ " };
                para.inlines.push(InlineNode::Text {
                    text: glyph.to_string(),
                    style: RunStyle::default(),
                });
            } else if let Some(top) = self.list_stack.last() {
                para.list_num_id = Some(top.num_id);
                para.list_level = Some(level);
            }
            self.pending_list_item = false;
        } else if !self.list_stack.is_empty() && para.indent_left_dxa.is_none() {
            // Subsequent paragraph inside a list item.
            let level = self.list_stack.len().min(9) as u32;
            para.indent_left_dxa = Some(360 * level);
        }

        para
    }

    fn ensure_current_para(&mut self) {
        if self.current_para.is_none() {
            let para = self.new_contextual_paragraph();
            self.current_para = Some(para);
        }
    }

    fn push_text_with_highlights(&mut self, text: &str) {
        let mut base_style = self.run_style.clone();
        if self.in_def_title {
            base_style.bold = true;
        }

        // Split inline `==highlighted==` segments when present.
        let mut rest = text;
        while let Some(start) = rest.find("==") {
            let before = &rest[..start];
            let after_open = &rest[start + 2..];
            if let Some(end) = after_open.find("==")
                && end > 0
            {
                if !before.is_empty() {
                    self.push_inline(InlineNode::Text {
                        text: before.to_string(),
                        style: base_style.clone(),
                    });
                }
                let mut hl_style = base_style.clone();
                hl_style.highlight = true;
                self.push_inline(InlineNode::Text {
                    text: after_open[..end].to_string(),
                    style: hl_style,
                });
                rest = &after_open[end + 2..];
                continue;
            }
            break;
        }

        if !rest.is_empty() {
            self.push_inline(InlineNode::Text {
                text: rest.to_string(),
                style: base_style,
            });
        }
    }

    fn push_inline(&mut self, node: InlineNode) {
        if let Some(link) = &mut self.link_capture {
            link.runs.push(node);
            return;
        }
        if let Some(cell) = &mut self.active_cell {
            cell.push(node);
            return;
        }
        self.ensure_current_para();
        if let Some(para) = &mut self.current_para {
            para.inlines.push(node);
        }
    }

    fn emit_image(&mut self, img: ImageCapture) {
        // Alt text describes the picture; the Markdown title is the fallback.
        let alt = if img.alt.trim().is_empty() {
            img.title.trim().to_string()
        } else {
            img.alt.trim().to_string()
        };
        match self.embed_local_image(&img.url) {
            Ok(embedded) => {
                let doc_pr_id = self.next_doc_pr_id;
                self.next_doc_pr_id += 1;
                self.push_inline(InlineNode::Image {
                    rel_id: embedded.rel_id,
                    doc_pr_id,
                    name: embedded.name,
                    alt,
                    width_emu: embedded.width_emu,
                    height_emu: embedded.height_emu,
                });
            }
            Err(problem) => {
                // Keep the reference in place so the export never fails on a bad image.
                let text = image_placeholder_text(&problem, &img.url, &alt);
                self.push_inline(InlineNode::Text {
                    text,
                    style: RunStyle {
                        italic: true,
                        color: Some("6B7280"),
                        ..RunStyle::default()
                    },
                });
            }
        }
    }

    fn embed_local_image(&mut self, url: &str) -> Result<EmbeddedImageRef, ImageProblem> {
        if is_remote_image_url(url) {
            return Err(ImageProblem::Remote);
        }
        // Same lookup as the editor preview: note folder, then vault root, then absolute paths.
        let found = resolve_local_image(url, self.base_dir.as_deref(), self.vault_root.as_deref())
            .ok_or(ImageProblem::Missing)?;
        let key = fs::canonicalize(&found).unwrap_or_else(|_| found.clone());
        if let Some(existing) = self.embedded_by_path.get(&key) {
            return Ok(existing.clone());
        }
        let mut bytes = fs::read(&found).map_err(|_| ImageProblem::Unsupported)?;
        let (ext, mut px_w, mut px_h) =
            detect_image_format_and_size(&bytes).ok_or(ImageProblem::Unsupported)?;
        if px_w == 0 || px_h == 0 {
            return Err(ImageProblem::Unsupported);
        }
        // Word draws JPEG pixels as stored and ignores EXIF orientation, so rotated camera
        // photos are re-encoded upright (matching the editor preview) before embedding.
        if ext == "jpg"
            && let Some((upright, w, h)) = upright_jpeg(&bytes)
        {
            bytes = upright;
            px_w = w;
            px_h = h;
        }

        // Convert pixels (assuming 96 DPI: 9525 EMU/px) and cap width to 6.0 inches (5,486,400 EMU).
        let max_w_emu: u64 = 5_486_400;
        let mut w_emu = u64::from(px_w) * 9525;
        let mut h_emu = u64::from(px_h) * 9525;
        if w_emu > max_w_emu {
            h_emu = (h_emu * max_w_emu) / w_emu;
            w_emu = max_w_emu;
        }

        let idx = self.images.len() + 1;
        let rel_id = self.alloc_rel_id();
        let name = format!("image{idx}.{ext}");
        let target = format!("media/{name}");
        self.images.push(EmbeddedImage {
            rel_id: rel_id.clone(),
            target,
            ext,
            bytes,
        });
        let embedded = EmbeddedImageRef {
            rel_id,
            name,
            width_emu: w_emu,
            height_emu: h_emu,
        };
        self.embedded_by_path.insert(key, embedded.clone());
        Ok(embedded)
    }

    fn flush_current_para(&mut self) {
        if let Some(para) = self.current_para.take() {
            self.emit_paragraph(para);
        }
    }

    fn emit_paragraph(&mut self, para: Paragraph) {
        if self.active_footnote_id.is_some() {
            self.active_footnote_paras.push(para);
        } else {
            self.blocks.push(BlockNode::Paragraph(para));
        }
    }

    fn finish(self, doc_title: &str) -> Result<Vec<u8>, ExportError> {
        let has_footnotes = !self.footnote_defs.is_empty() || !self.footnote_ids.is_empty();
        let mut image_exts: Vec<&'static str> = Vec::new();
        for img in &self.images {
            if !image_exts.contains(&img.ext) {
                image_exts.push(img.ext);
            }
        }

        let mut buf = Cursor::new(Vec::new());
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        // 1. [Content_Types].xml
        zip.start_file("[Content_Types].xml", opts)?;
        zip.write_all(build_content_types(has_footnotes, &image_exts).as_bytes())?;

        // 2. _rels/.rels
        zip.start_file("_rels/.rels", opts)?;
        zip.write_all(ROOT_RELS_XML.as_bytes())?;

        // 3. docProps/core.xml
        zip.start_file("docProps/core.xml", opts)?;
        zip.write_all(build_core_props(doc_title).as_bytes())?;

        // 4. word/styles.xml
        zip.start_file("word/styles.xml", opts)?;
        zip.write_all(STYLES_XML.as_bytes())?;

        // 5. word/numbering.xml
        zip.start_file("word/numbering.xml", opts)?;
        zip.write_all(build_numbering_xml(&self.ordered_overrides).as_bytes())?;

        // 6. word/_rels/document.xml.rels
        zip.start_file("word/_rels/document.xml.rels", opts)?;
        zip.write_all(
            build_document_rels(has_footnotes, &self.external_links, &self.images).as_bytes(),
        )?;

        // 7. word/footnotes.xml (if needed)
        if has_footnotes {
            zip.start_file("word/footnotes.xml", opts)?;
            zip.write_all(build_footnotes_xml(&self.footnote_defs).as_bytes())?;
        }

        // 8. word/media/*
        for img in &self.images {
            zip.start_file(format!("word/{}", img.target), opts)?;
            zip.write_all(&img.bytes)?;
        }

        // 9. word/document.xml
        zip.start_file("word/document.xml", opts)?;
        zip.write_all(build_document_xml(&self.blocks).as_bytes())?;

        zip.finish()?;
        Ok(buf.into_inner())
    }
}

// ---------------------------------------------------------------------------
// Minimal PNG / JPEG dimension sniffing (zero extra dependencies)
// ---------------------------------------------------------------------------

fn detect_image_format_and_size(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    // PNG: 8-byte signature + IHDR chunk (width at 16..20, height at 20..24)
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some(("png", w, h));
    }
    // JPEG: SOI (FF D8) followed by SOF0/SOF2 marker
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 4 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            i += 2;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF)
                && seg_len >= 7
            {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return Some(("jpg", w, h));
            }
            i += seg_len;
        }
    }
    // GIF: "GIF87a"/"GIF89a" + logical screen width/height (u16 little-endian)
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some(("gif", w, h));
    }
    // BMP: "BM" + BITMAPINFOHEADER (size >= 40) with width/height i32 at 18/22 (negative height = top-down)
    if bytes.len() >= 26
        && bytes.starts_with(b"BM")
        && u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]) >= 40
    {
        let raw_w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let raw_h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        if raw_w > 0 && raw_h != 0 {
            return Some(("bmp", raw_w as u32, raw_h.unsigned_abs()));
        }
    }
    None
}

/// Re-encode a JPEG whose EXIF orientation is not "upright" so its pixels are stored upright.
///
/// Returns the new bytes and pixel size, or `None` when the image is already upright or cannot
/// be decoded or re-encoded (the original bytes are then embedded unchanged).
fn upright_jpeg(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    use image::codecs::jpeg::JpegEncoder;
    use image::metadata::Orientation;
    use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

    let mut decoder = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg)
        .into_decoder()
        .ok()?;
    let orientation = decoder.orientation().ok()?;
    if orientation == Orientation::NoTransforms {
        return None;
    }
    let mut decoded = DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    let rgb = decoded.to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 92)
        .encode_image(&rgb)
        .ok()?;
    Some((out, rgb.width(), rgb.height()))
}

// ---------------------------------------------------------------------------
// OOXML Serialization Helpers
// ---------------------------------------------------------------------------

/// Visible stand-in for an image that could not be embedded, placed where the image was.
fn image_placeholder_text(problem: &ImageProblem, url: &str, alt: &str) -> String {
    let url = url.trim();
    match problem {
        ImageProblem::Remote => format!("[Image not embedded (remote link): {url}]"),
        ImageProblem::Missing if alt.is_empty() => format!("[Missing image: {url}]"),
        ImageProblem::Missing => format!("[Missing image: {alt} ({url})]"),
        ImageProblem::Unsupported if alt.is_empty() => format!("[Unsupported image: {url}]"),
        ImageProblem::Unsupported => format!("[Unsupported image: {alt} ({url})]"),
    }
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control characters.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

fn build_content_types(has_footnotes: bool, image_exts: &[&str]) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
"#,
    );
    for ext in image_exts {
        let mime = match *ext {
            "png" => "image/png",
            "jpg" => "image/jpeg",
            "gif" => "image/gif",
            "bmp" => "image/bmp",
            _ => continue,
        };
        let _ = writeln!(
            xml,
            r#"  <Default Extension="{ext}" ContentType="{mime}"/>"#
        );
    }
    xml.push_str(
        r#"  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
"#,
    );
    if has_footnotes {
        xml.push_str(
            r#"  <Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/>"#,
        );
        xml.push('\n');
    }
    xml.push_str("</Types>\n");
    xml
}

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>
"#;

fn build_core_props(title: &str) -> String {
    let now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    let escaped_title = xml_escape(title);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <dc:title>{escaped_title}</dc:title>
  <dc:creator>CC Writer</dc:creator>
  <dcterms:created xsi:type="dcterms:W3CDTF">{now}</dcterms:created>
  <dcterms:modified xsi:type="dcterms:W3CDTF">{now}</dcterms:modified>
</cp:coreProperties>
"#
    )
}

fn build_document_rels(
    has_footnotes: bool,
    links: &[ExternalLink],
    images: &[EmbeddedImage],
) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
"#,
    );
    if has_footnotes {
        xml.push_str(
            r#"  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#,
        );
        xml.push('\n');
    }
    for link in links {
        let _ = writeln!(
            xml,
            r#"  <Relationship Id="{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="{}" TargetMode="External"/>"#,
            link.rel_id,
            xml_escape(&link.url)
        );
    }
    for img in images {
        let _ = writeln!(
            xml,
            r#"  <Relationship Id="{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{}"/>"#,
            img.rel_id,
            xml_escape(&img.target)
        );
    }
    xml.push_str("</Relationships>\n");
    xml
}

const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Helvetica Neue" w:hAnsi="Helvetica Neue" w:cs="Helvetica Neue"/>
        <w:color w:val="1F2937"/>
        <w:sz w:val="22"/>
        <w:szCs w:val="22"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault>
      <w:pPr>
        <w:spacing w:after="120" w:line="276" w:lineRule="auto"/>
      </w:pPr>
    </w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
    <w:qFormat/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:spacing w:before="320" w:after="120"/>
      <w:outlineLvl w:val="0"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:color w:val="111827"/>
      <w:sz w:val="40"/>
      <w:szCs w:val="40"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:spacing w:before="260" w:after="100"/>
      <w:outlineLvl w:val="1"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:color w:val="111827"/>
      <w:sz w:val="32"/>
      <w:szCs w:val="32"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:spacing w:before="220" w:after="80"/>
      <w:outlineLvl w:val="2"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:color w:val="111827"/>
      <w:sz w:val="26"/>
      <w:szCs w:val="26"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading4">
    <w:name w:val="heading 4"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:spacing w:before="180" w:after="60"/>
      <w:outlineLvl w:val="3"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:color w:val="374151"/>
      <w:sz w:val="24"/>
      <w:szCs w:val="24"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading5">
    <w:name w:val="heading 5"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:spacing w:before="160" w:after="60"/>
      <w:outlineLvl w:val="4"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:color w:val="4B5563"/>
      <w:sz w:val="22"/>
      <w:szCs w:val="22"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading6">
    <w:name w:val="heading 6"/>
    <w:basedOn w:val="Normal"/>
    <w:next w:val="Normal"/>
    <w:qFormat/>
    <w:pPr>
      <w:keepNext/>
      <w:spacing w:before="140" w:after="40"/>
      <w:outlineLvl w:val="5"/>
    </w:pPr>
    <w:rPr>
      <w:b/>
      <w:i/>
      <w:color w:val="6B7280"/>
      <w:sz w:val="22"/>
      <w:szCs w:val="22"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Quote">
    <w:name w:val="Quote"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr>
      <w:spacing w:before="80" w:after="80"/>
      <w:ind w:left="360"/>
    </w:pPr>
    <w:rPr>
      <w:i/>
      <w:color w:val="4B5563"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="CodeBlock">
    <w:name w:val="Code Block"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr>
      <w:spacing w:before="80" w:after="120" w:line="240" w:lineRule="auto"/>
      <w:ind w:left="160" w:right="160"/>
    </w:pPr>
    <w:rPr>
      <w:rFonts w:ascii="Menlo" w:hAnsi="Menlo" w:cs="Courier New"/>
      <w:color w:val="1F2937"/>
      <w:sz w:val="19"/>
      <w:szCs w:val="19"/>
    </w:rPr>
  </w:style>
  <w:style w:type="character" w:styleId="CodeChar">
    <w:name w:val="Code"/>
    <w:rPr>
      <w:rFonts w:ascii="Menlo" w:hAnsi="Menlo" w:cs="Courier New"/>
      <w:shd w:val="clear" w:color="auto" w:fill="F3F4F6"/>
      <w:sz w:val="20"/>
      <w:szCs w:val="20"/>
    </w:rPr>
  </w:style>
  <w:style w:type="character" w:styleId="Hyperlink">
    <w:name w:val="Hyperlink"/>
    <w:rPr>
      <w:color w:val="1D4ED8"/>
      <w:u w:val="single"/>
    </w:rPr>
  </w:style>
  <w:style w:type="character" w:styleId="FootnoteReference">
    <w:name w:val="footnote reference"/>
    <w:rPr>
      <w:vertAlign w:val="superscript"/>
    </w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="FootnoteText">
    <w:name w:val="footnote text"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr>
      <w:spacing w:after="60" w:line="240" w:lineRule="auto"/>
    </w:pPr>
    <w:rPr>
      <w:sz w:val="19"/>
      <w:szCs w:val="19"/>
    </w:rPr>
  </w:style>
</w:styles>
"#;

fn build_numbering_xml(ordered_overrides: &[OrderedListOverride]) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
"#,
    );
    let bullets = ["•", "◦", "▪"];
    for lvl in 0..9u32 {
        let left = 360 * (lvl + 1);
        let bullet = bullets[(lvl as usize) % bullets.len()];
        let _ = write!(
            xml,
            r#"    <w:lvl w:ilvl="{lvl}">
      <w:start w:val="1"/>
      <w:numFmt w:val="bullet"/>
      <w:lvlText w:val="{bullet}"/>
      <w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="{left}" w:hanging="180"/></w:pPr>
    </w:lvl>
"#
        );
    }
    xml.push_str(
        r#"  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
"#,
    );
    let fmts = ["decimal", "lowerLetter", "lowerRoman"];
    for lvl in 0..9u32 {
        let left = 360 * (lvl + 1);
        let fmt = fmts[(lvl as usize) % fmts.len()];
        let num_placeholder = lvl + 1;
        let _ = write!(
            xml,
            r#"    <w:lvl w:ilvl="{lvl}">
      <w:start w:val="1"/>
      <w:numFmt w:val="{fmt}"/>
      <w:lvlText w:val="%{num_placeholder}."/>
      <w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="{left}" w:hanging="240"/></w:pPr>
    </w:lvl>
"#
        );
    }
    xml.push_str(
        r#"  </w:abstractNum>
  <w:num w:numId="1">
    <w:abstractNumId w:val="0"/>
  </w:num>
"#,
    );
    for ov in ordered_overrides {
        let _ = write!(
            xml,
            r#"  <w:num w:numId="{}">
    <w:abstractNumId w:val="1"/>
    <w:lvlOverride w:ilvl="0">
      <w:startOverride w:val="{}"/>
    </w:lvlOverride>
  </w:num>
"#,
            ov.num_id, ov.start
        );
    }
    xml.push_str("</w:numbering>\n");
    xml
}

fn build_footnotes_xml(defs: &HashMap<u32, Vec<Paragraph>>) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:footnote w:type="separator" w:id="-1">
    <w:p><w:r><w:separator/></w:r></w:p>
  </w:footnote>
  <w:footnote w:type="continuationSeparator" w:id="0">
    <w:p><w:r><w:continuationSeparator/></w:r></w:p>
  </w:footnote>
"#,
    );

    let mut ids: Vec<u32> = defs.keys().copied().collect();
    ids.sort_unstable();

    for id in ids {
        let _ = writeln!(xml, r#"  <w:footnote w:id="{id}">"#);
        if let Some(paras) = defs.get(&id) {
            for (idx, p) in paras.iter().enumerate() {
                if idx == 0 {
                    let mut first = p.clone();
                    first.inlines.insert(
                        0,
                        InlineNode::Text {
                            text: " ".to_string(),
                            style: RunStyle::default(),
                        },
                    );
                    write_paragraph_xml(&mut xml, &first, true);
                } else {
                    write_paragraph_xml(&mut xml, p, false);
                }
            }
        }
        xml.push_str("  </w:footnote>\n");
    }

    xml.push_str("</w:footnotes>\n");
    xml
}

fn build_document_xml(blocks: &[BlockNode]) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
  <w:body>
"#,
    );

    for block in blocks {
        match block {
            BlockNode::Paragraph(p) => write_paragraph_xml(&mut xml, p, false),
            BlockNode::Table(t) => write_table_xml(&mut xml, t),
        }
    }

    // Standard US Letter page size (8.5 x 11 in) with 1 inch margins.
    xml.push_str(
        r#"    <w:sectPr>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
    </w:sectPr>
  </w:body>
</w:document>
"#,
    );
    xml
}

fn write_paragraph_xml(xml: &mut String, p: &Paragraph, prepend_footnote_ref: bool) {
    xml.push_str("    <w:p>\n");

    let has_ppr = p.style_id.is_some()
        || p.align.is_some()
        || p.list_num_id.is_some()
        || p.indent_left_dxa.is_some()
        || p.space_before_dxa.is_some()
        || p.space_after_dxa.is_some()
        || p.shading_fill.is_some()
        || p.left_border_color.is_some()
        || p.bottom_border_color.is_some()
        || p.keep_next
        || p.keep_lines;

    if has_ppr {
        xml.push_str("      <w:pPr>\n");
        if let Some(style) = p.style_id {
            let _ = writeln!(xml, r#"        <w:pStyle w:val="{style}"/>"#);
        }
        if p.keep_next {
            xml.push_str("        <w:keepNext/>\n");
        }
        if p.keep_lines {
            xml.push_str("        <w:keepLines/>\n");
        }
        if let (Some(num_id), Some(ilvl)) = (p.list_num_id, p.list_level) {
            let _ = writeln!(
                xml,
                r#"        <w:numPr><w:ilvl w:val="{ilvl}"/><w:numId w:val="{num_id}"/></w:numPr>"#
            );
        }
        if p.left_border_color.is_some() || p.bottom_border_color.is_some() {
            xml.push_str("        <w:pBdr>\n");
            if let Some(color) = p.left_border_color {
                let _ = writeln!(
                    xml,
                    r#"          <w:left w:val="single" w:sz="18" w:space="12" w:color="{color}"/>"#
                );
            }
            if let Some(color) = p.bottom_border_color {
                let _ = writeln!(
                    xml,
                    r#"          <w:bottom w:val="single" w:sz="6" w:space="4" w:color="{color}"/>"#
                );
            }
            xml.push_str("        </w:pBdr>\n");
        }
        if let Some(fill) = p.shading_fill {
            let _ = writeln!(
                xml,
                r#"        <w:shd w:val="clear" w:color="auto" w:fill="{fill}"/>"#
            );
        }
        if p.space_before_dxa.is_some() || p.space_after_dxa.is_some() {
            xml.push_str("        <w:spacing");
            if let Some(before) = p.space_before_dxa {
                let _ = write!(xml, r#" w:before="{before}""#);
            }
            if let Some(after) = p.space_after_dxa {
                let _ = write!(xml, r#" w:after="{after}""#);
            }
            xml.push_str("/>\n");
        }
        if let Some(left) = p.indent_left_dxa {
            let _ = writeln!(xml, r#"        <w:ind w:left="{left}"/>"#);
        }
        if let Some(align) = p.align {
            let val = match align {
                ParaAlign::Left => "left",
                ParaAlign::Center => "center",
                ParaAlign::Right => "right",
            };
            let _ = writeln!(xml, r#"        <w:jc w:val="{val}"/>"#);
        }
        xml.push_str("      </w:pPr>\n");
    }

    if prepend_footnote_ref {
        xml.push_str(
            r#"      <w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteRef/></w:r>"#,
        );
        xml.push('\n');
    }

    for node in &p.inlines {
        write_inline_xml(xml, node, false);
    }

    xml.push_str("    </w:p>\n");
}

fn write_inline_xml(xml: &mut String, node: &InlineNode, force_hyperlink_style: bool) {
    match node {
        InlineNode::Text { text, style } => {
            xml.push_str("      <w:r>");
            let has_rpr = force_hyperlink_style
                || style.bold
                || style.italic
                || style.strike
                || style.underline
                || style.code
                || style.highlight
                || style.superscript
                || style.subscript
                || style.color.is_some();
            if has_rpr {
                xml.push_str("<w:rPr>");
                if force_hyperlink_style {
                    xml.push_str(r#"<w:rStyle w:val="Hyperlink"/>"#);
                } else if style.code {
                    xml.push_str(r#"<w:rStyle w:val="CodeChar"/>"#);
                }
                if style.bold {
                    xml.push_str("<w:b/>");
                }
                if style.italic {
                    xml.push_str("<w:i/>");
                }
                if style.strike {
                    xml.push_str("<w:strike/>");
                }
                if style.underline {
                    xml.push_str(r#"<w:u w:val="single"/>"#);
                }
                if let Some(color) = style.color {
                    let _ = write!(xml, r#"<w:color w:val="{color}"/>"#);
                }
                if style.highlight {
                    xml.push_str(r#"<w:highlight w:val="yellow"/>"#);
                }
                if style.superscript {
                    xml.push_str(r#"<w:vertAlign w:val="superscript"/>"#);
                } else if style.subscript {
                    xml.push_str(r#"<w:vertAlign w:val="subscript"/>"#);
                }
                xml.push_str("</w:rPr>");
            }
            let _ = write!(
                xml,
                r#"<w:t xml:space="preserve">{}</w:t>"#,
                xml_escape(text)
            );
            xml.push_str("</w:r>\n");
        }
        InlineNode::LineBreak => {
            xml.push_str("      <w:r><w:br/></w:r>\n");
        }
        InlineNode::Hyperlink { rel_id, runs } => {
            let _ = writeln!(xml, r#"      <w:hyperlink r:id="{rel_id}">"#);
            for child in runs {
                write_inline_xml(xml, child, true);
            }
            xml.push_str("      </w:hyperlink>\n");
        }
        InlineNode::FootnoteRef { id } => {
            let _ = writeln!(
                xml,
                r#"      <w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="{id}"/></w:r>"#
            );
        }
        InlineNode::Image {
            rel_id,
            doc_pr_id,
            name,
            alt,
            width_emu,
            height_emu,
        } => {
            let esc_name = xml_escape(name);
            let esc_alt = xml_escape(alt);
            let _ = write!(
                xml,
                r#"      <w:r>
        <w:drawing>
          <wp:inline distT="0" distB="0" distL="0" distR="0">
            <wp:extent cx="{width_emu}" cy="{height_emu}"/>
            <wp:docPr id="{doc_pr_id}" name="{esc_name}" descr="{esc_alt}"/>
            <a:graphic>
              <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                <pic:pic>
                  <pic:nvPicPr>
                    <pic:cNvPr id="{doc_pr_id}" name="{esc_name}"/>
                    <pic:cNvPicPr/>
                  </pic:nvPicPr>
                  <pic:blipFill>
                    <a:blip r:embed="{rel_id}"/>
                    <a:stretch><a:fillRect/></a:stretch>
                  </pic:blipFill>
                  <pic:spPr>
                    <a:xfrm>
                      <a:off x="0" y="0"/>
                      <a:ext cx="{width_emu}" cy="{height_emu}"/>
                    </a:xfrm>
                    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
                  </pic:spPr>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:inline>
        </w:drawing>
      </w:r>
"#
            );
        }
    }
}

fn write_table_xml(xml: &mut String, table: &TableData) {
    let col_count = table
        .rows
        .iter()
        .map(|r| r.cells.len())
        .max()
        .unwrap_or(0)
        .max(table.alignments.len())
        .max(1);
    let total_w: u32 = 9360;
    let col_w = total_w / (col_count as u32);

    xml.push_str(
        r#"    <w:tbl>
      <w:tblPr>
        <w:tblW w:w="9360" w:type="dxa"/>
        <w:tblBorders>
          <w:top w:val="single" w:sz="4" w:space="0" w:color="D1D5DB"/>
          <w:left w:val="single" w:sz="4" w:space="0" w:color="D1D5DB"/>
          <w:bottom w:val="single" w:sz="4" w:space="0" w:color="D1D5DB"/>
          <w:right w:val="single" w:sz="4" w:space="0" w:color="D1D5DB"/>
          <w:insideH w:val="single" w:sz="4" w:space="0" w:color="D1D5DB"/>
          <w:insideV w:val="single" w:sz="4" w:space="0" w:color="D1D5DB"/>
        </w:tblBorders>
        <w:tblCellMar>
          <w:top w:w="80" w:type="dxa"/>
          <w:left w:w="120" w:type="dxa"/>
          <w:bottom w:w="80" w:type="dxa"/>
          <w:right w:w="120" w:type="dxa"/>
        </w:tblCellMar>
      </w:tblPr>
      <w:tblGrid>
"#,
    );
    for _ in 0..col_count {
        let _ = writeln!(xml, r#"        <w:gridCol w:w="{col_w}"/>"#);
    }
    xml.push_str("      </w:tblGrid>\n");

    for row in &table.rows {
        xml.push_str("      <w:tr>\n");
        if row.is_header {
            xml.push_str("        <w:trPr><w:tblHeader/></w:trPr>\n");
        }
        for col_idx in 0..col_count {
            xml.push_str("        <w:tc>\n");
            xml.push_str("          <w:tcPr>\n");
            let _ = writeln!(xml, r#"            <w:tcW w:w="{col_w}" w:type="dxa"/>"#);
            if row.is_header {
                xml.push_str(
                    r#"            <w:shd w:val="clear" w:color="auto" w:fill="F3F4F6"/>"#,
                );
                xml.push('\n');
            }
            xml.push_str("          </w:tcPr>\n");

            let mut cell_para = Paragraph::normal();
            cell_para.space_after_dxa = Some(0);
            cell_para.align = match table.alignments.get(col_idx).copied() {
                Some(Alignment::Center) => Some(ParaAlign::Center),
                Some(Alignment::Right) => Some(ParaAlign::Right),
                _ => Some(ParaAlign::Left),
            };
            if let Some(cell) = row.cells.get(col_idx) {
                if row.is_header {
                    cell_para.inlines = cell.inlines.iter().map(make_inline_bold).collect();
                } else {
                    cell_para.inlines = cell.inlines.clone();
                }
            }
            write_paragraph_xml(xml, &cell_para, false);
            xml.push_str("        </w:tc>\n");
        }
        xml.push_str("      </w:tr>\n");
    }

    xml.push_str("    </w:tbl>\n");
}

fn make_inline_bold(node: &InlineNode) -> InlineNode {
    match node {
        InlineNode::Text { text, style } => {
            let mut s = style.clone();
            s.bold = true;
            InlineNode::Text {
                text: text.clone(),
                style: s,
            }
        }
        InlineNode::Hyperlink { rel_id, runs } => InlineNode::Hyperlink {
            rel_id: rel_id.clone(),
            runs: runs.iter().map(make_inline_bold).collect(),
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use zip::ZipArchive;

    fn read_zip_part(bytes: &[u8], name: &str) -> String {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).expect("valid zip archive");
        let mut file = archive.by_name(name).expect("zip entry exists");
        let mut content = String::new();
        file.read_to_string(&mut content).expect("utf-8 xml");
        content
    }

    #[test]
    fn exports_headings_formatting_lists_tables_code_and_strips_frontmatter() {
        let md = r#"---
title: Quarterly Review
author: Alice
---

# Main Heading

A paragraph with **bold**, *italic*, ~~strike~~, `inline code`, ==highlighted==, and a [link](https://example.com).

- First bullet
  - Nested bullet
- [ ] Unchecked task
- [x] Checked task

1. First item
2. Second item

> [!NOTE]
> Callout body text.

```rust
fn main() {
    println!("hello & <world>");
}
```

| Name | Score |
| :--- | ----: |
| Ada | 100 |

Footnote reference[^1].

[^1]: Footnote explanation.
"#;

        let bytes = markdown_to_docx_bytes(md, &DocxExportOptions::default()).unwrap();

        let core = read_zip_part(&bytes, "docProps/core.xml");
        assert!(core.contains("<dc:title>Quarterly Review</dc:title>"));

        let doc = read_zip_part(&bytes, "word/document.xml");
        // Frontmatter stripped
        assert!(!doc.contains("author: Alice"));
        // Heading & inline formatting
        assert!(doc.contains(r#"<w:pStyle w:val="Heading1"/>"#));
        assert!(doc.contains("Main Heading"));
        assert!(doc.contains("<w:b/>"));
        assert!(doc.contains("<w:i/>"));
        assert!(doc.contains("<w:strike/>"));
        assert!(doc.contains(r#"<w:rStyle w:val="CodeChar"/>"#));
        assert!(doc.contains(r#"<w:highlight w:val="yellow"/>"#));
        // Hyperlink
        assert!(doc.contains("<w:hyperlink r:id="));
        // Tasks
        assert!(doc.contains("☐ "));
        assert!(doc.contains("☑ "));
        // Callout
        assert!(doc.contains("NOTE"));
        assert!(doc.contains("Callout body text."));
        // XML escaping in code block
        assert!(doc.contains("hello &amp; &lt;world&gt;"));
        // Table & right alignment
        assert!(doc.contains("<w:tbl>"));
        assert!(doc.contains("<w:tblHeader/>"));
        assert!(doc.contains(r#"<w:jc w:val="right"/>"#));
        // Footnote reference
        assert!(doc.contains(r#"<w:footnoteReference w:id="1"/>"#));

        let rels = read_zip_part(&bytes, "word/_rels/document.xml.rels");
        assert!(rels.contains("https://example.com"));
        assert!(rels.contains("footnotes.xml"));

        let footnotes = read_zip_part(&bytes, "word/footnotes.xml");
        assert!(footnotes.contains("Footnote explanation."));
    }

    #[test]
    fn resolve_export_path_appends_docx_and_handles_directories() {
        let doc = Path::new("/tmp/vault/chapter-1.md");
        let default_dir = Path::new("/tmp/default");

        assert_eq!(
            resolve_export_path("out", Some(doc), default_dir),
            PathBuf::from("/tmp/vault/out.docx")
        );
        assert_eq!(
            resolve_export_path("out.docx", Some(doc), default_dir),
            PathBuf::from("/tmp/vault/out.docx")
        );
        assert_eq!(
            resolve_export_path("/tmp/custom/report", Some(doc), default_dir),
            PathBuf::from("/tmp/custom/report.docx")
        );
        assert_eq!(
            resolve_export_path("subdir/", Some(doc), default_dir),
            PathBuf::from("/tmp/vault/subdir/chapter-1.docx")
        );
        assert_eq!(suggested_export_filename(Some(doc)), "chapter-1.docx");
        assert_eq!(suggested_export_filename(None), "Untitled.docx");
    }

    #[test]
    fn exports_embedded_local_png_image() {
        let dir = std::env::temp_dir().join(format!("ccw_docx_img_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        // Minimal valid 1x1 PNG header + data
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&100u32.to_be_bytes()); // width
        png.extend_from_slice(&50u32.to_be_bytes()); // height
        png.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        fs::write(dir.join("pic.png"), &png).unwrap();

        let opts = DocxExportOptions {
            title: Some("With Image".to_string()),
            base_dir: Some(dir.clone()),
            vault_root: None,
        };
        let bytes = markdown_to_docx_bytes("![Alt text](pic.png)", &opts).unwrap();
        let doc = read_zip_part(&bytes, "word/document.xml");
        assert!(doc.contains("<w:drawing>"));
        assert!(doc.contains(r#"descr="Alt text""#));

        let ct = read_zip_part(&bytes, "[Content_Types].xml");
        assert!(ct.contains(r#"Extension="png""#));

        let _ = fs::remove_dir_all(&dir);
    }

    /// Minimal PNG header declaring the given pixel size.
    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&w.to_be_bytes());
        png.extend_from_slice(&h.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        png
    }

    fn zip_names(bytes: &[u8]) -> Vec<String> {
        let archive = ZipArchive::new(Cursor::new(bytes)).expect("valid zip archive");
        archive.file_names().map(str::to_string).collect()
    }

    /// Unique scratch vault directory automatically removed on drop.
    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("ccw_docx_{tag}_{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn images_fall_back_to_vault_root_with_encoded_names() {
        let vault_guard = TempDirGuard::new("vault_root");
        let vault = vault_guard.path();
        let note_dir = vault.join("chapters");
        fs::create_dir_all(vault.join("images")).unwrap();
        fs::create_dir_all(&note_dir).unwrap();
        fs::write(vault.join("images/Screenshot Demo.png"), png_bytes(4, 3)).unwrap();

        let opts = DocxExportOptions {
            title: None,
            base_dir: Some(note_dir),
            vault_root: Some(vault.to_path_buf()),
        };
        let md = "Intro\n\n![Demo](images/Screenshot%20Demo.png)\n";
        let bytes = markdown_to_docx_bytes(md, &opts).unwrap();
        let doc = read_zip_part(&bytes, "word/document.xml");
        assert!(doc.contains("<w:drawing>"));
        assert!(doc.contains(r#"descr="Demo""#));
        assert!(zip_names(&bytes).contains(&"word/media/image1.png".to_string()));
    }

    #[test]
    fn image_is_embedded_in_place_within_its_paragraph() {
        let dir = TempDirGuard::new("order");
        fs::write(dir.path().join("pic.png"), png_bytes(2, 2)).unwrap();
        let opts = DocxExportOptions {
            title: None,
            base_dir: Some(dir.path().to_path_buf()),
            vault_root: None,
        };
        let bytes = markdown_to_docx_bytes("Before ![Pic](pic.png) after", &opts).unwrap();
        let doc = read_zip_part(&bytes, "word/document.xml");
        let before = doc.find("Before").unwrap();
        let drawing = doc.find("<w:drawing>").unwrap();
        let after = doc.find("after").unwrap();
        assert!(before < drawing && drawing < after);
    }

    #[test]
    fn missing_remote_and_unsupported_images_become_placeholders() {
        let dir = TempDirGuard::new("graceful");
        fs::write(dir.path().join("notes.png"), b"not really a png").unwrap();
        let opts = DocxExportOptions {
            title: None,
            base_dir: Some(dir.path().to_path_buf()),
            vault_root: None,
        };
        let md = "![Gone](nope.png)\n\n![Web](https://example.com/a.png)\n\n![Broken](notes.png)\n\n![](missing.jpg)\n";
        let bytes = markdown_to_docx_bytes(md, &opts).expect("export still succeeds");
        let doc = read_zip_part(&bytes, "word/document.xml");
        assert!(!doc.contains("<w:drawing>"));
        assert!(doc.contains("[Missing image: Gone (nope.png)]"));
        assert!(doc.contains("[Image not embedded (remote link): https://example.com/a.png]"));
        assert!(doc.contains("[Unsupported image: Broken (notes.png)]"));
        assert!(doc.contains("[Missing image: missing.jpg]"));
        // Placeholder order matches document order.
        assert!(
            doc.find("[Missing image: Gone").unwrap() < doc.find("[Image not embedded").unwrap()
        );

        // Without any base directory, relative images are missing rather than an error.
        let bytes = markdown_to_docx_bytes("![x](pic.png)", &DocxExportOptions::default()).unwrap();
        assert!(
            read_zip_part(&bytes, "word/document.xml").contains("[Missing image: x (pic.png)]")
        );
    }

    #[test]
    fn repeated_images_share_one_media_part_and_title_is_fallback_alt() {
        let dir = TempDirGuard::new("dedupe");
        fs::write(dir.path().join("pic.png"), png_bytes(10, 10)).unwrap();
        let opts = DocxExportOptions {
            title: None,
            base_dir: Some(dir.path().to_path_buf()),
            vault_root: None,
        };
        let md = "![One](pic.png)\n\n![Two](./pic.png)\n\n![](pic.png \"Cover art\")\n";
        let bytes = markdown_to_docx_bytes(md, &opts).unwrap();
        let media: Vec<_> = zip_names(&bytes)
            .into_iter()
            .filter(|n| n.starts_with("word/media/"))
            .collect();
        assert_eq!(media, vec!["word/media/image1.png".to_string()]);
        let doc = read_zip_part(&bytes, "word/document.xml");
        assert_eq!(doc.matches("<w:drawing>").count(), 3);
        assert!(doc.contains(r#"descr="Cover art""#));
    }

    /// A 4x2 JPEG carrying an EXIF Orientation tag (big-endian TIFF, one IFD entry).
    fn jpeg_with_orientation(orientation: u16) -> Vec<u8> {
        use image::codecs::jpeg::JpegEncoder;
        let pixels = image::RgbImage::from_pixel(4, 2, image::Rgb([200, 30, 30]));
        let mut plain = Vec::new();
        JpegEncoder::new_with_quality(&mut plain, 90)
            .encode_image(&pixels)
            .unwrap();
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08".to_vec();
        exif.extend_from_slice(&1u16.to_be_bytes()); // one IFD entry
        exif.extend_from_slice(&0x0112u16.to_be_bytes()); // Orientation
        exif.extend_from_slice(&3u16.to_be_bytes()); // SHORT
        exif.extend_from_slice(&1u32.to_be_bytes()); // count
        exif.extend_from_slice(&orientation.to_be_bytes());
        exif.extend_from_slice(&[0, 0]); // value padding
        exif.extend_from_slice(&0u32.to_be_bytes()); // no next IFD
        let mut out = plain[..2].to_vec(); // SOI
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(&plain[2..]);
        out
    }

    #[test]
    fn rotated_jpegs_are_embedded_upright() {
        let dir = TempDirGuard::new("exif");
        fs::write(dir.path().join("rotated.jpg"), jpeg_with_orientation(6)).unwrap();
        fs::write(dir.path().join("upright.jpg"), jpeg_with_orientation(1)).unwrap();
        let opts = DocxExportOptions {
            title: None,
            base_dir: Some(dir.path().to_path_buf()),
            vault_root: None,
        };

        // Orientation 6 (90 degrees clockwise): stored 4x2, displayed 2x4.
        let bytes = markdown_to_docx_bytes("![R](rotated.jpg)", &opts).unwrap();
        let doc = read_zip_part(&bytes, "word/document.xml");
        assert!(
            doc.contains(r#"<wp:extent cx="19050" cy="38100"/>"#),
            "{doc}"
        );
        let mut archive = ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut media = Vec::new();
        archive
            .by_name("word/media/image1.jpg")
            .unwrap()
            .read_to_end(&mut media)
            .unwrap();
        let embedded = image::load_from_memory(&media).unwrap();
        assert_eq!((embedded.width(), embedded.height()), (2, 4));

        // Already-upright photos are embedded byte for byte.
        let bytes = markdown_to_docx_bytes("![U](upright.jpg)", &opts).unwrap();
        let doc = read_zip_part(&bytes, "word/document.xml");
        assert!(
            doc.contains(r#"<wp:extent cx="38100" cy="19050"/>"#),
            "{doc}"
        );
    }

    #[test]
    fn exports_gif_and_bmp_images_with_content_types() {
        let dir = TempDirGuard::new("gif_bmp");
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&7u16.to_le_bytes());
        gif.extend_from_slice(&5u16.to_le_bytes());
        gif.extend_from_slice(&[0; 8]);
        fs::write(dir.path().join("anim.gif"), &gif).unwrap();

        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&[0; 12]); // file size, reserved, pixel offset
        bmp.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER size
        bmp.extend_from_slice(&3i32.to_le_bytes()); // width
        bmp.extend_from_slice(&(-2i32).to_le_bytes()); // height (top-down)
        fs::write(dir.path().join("scan.bmp"), &bmp).unwrap();

        let opts = DocxExportOptions {
            title: None,
            base_dir: Some(dir.path().to_path_buf()),
            vault_root: None,
        };
        let bytes = markdown_to_docx_bytes("![G](anim.gif)\n\n![B](scan.bmp)\n", &opts).unwrap();
        let names = zip_names(&bytes);
        assert!(names.contains(&"word/media/image1.gif".to_string()));
        assert!(names.contains(&"word/media/image2.bmp".to_string()));
        let ct = read_zip_part(&bytes, "[Content_Types].xml");
        assert!(ct.contains(r#"Extension="gif" ContentType="image/gif""#));
        assert!(ct.contains(r#"Extension="bmp" ContentType="image/bmp""#));
    }
}
