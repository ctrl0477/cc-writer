//! CommonMark + GFM + leading YAML frontmatter parser, revision-keyed style cache,
//! and sentence/paragraph Focus Dimming resolver.
//!
//! Pure Rust with zero GPUI dependency so all byte-offset invariants, UTF-8 safety,
//! frontmatter exclusion, and 50k-word performance can be verified headlessly.

use crate::buffer::TextBuffer;
use crate::config::FocusDimmingMode;
use crate::markdown_fmt::{
    format_footnote_badge, push_pretty_latex_math, push_unicode_script, tokenize_code_line,
};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag,
    TagEnd,
};
use std::hash::{Hash, Hasher};
use std::ops::Range;

/// Leading YAML frontmatter block (`---` ... `---` or `...`) at byte 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterSpan {
    /// Exact byte range of the frontmatter block in the document (always starts at `0`).
    pub byte_range: Range<usize>,
    /// Exclusive logical line range (`0..end_line`) occupied by frontmatter.
    pub line_range: Range<usize>,
    /// Exact byte offset where body Markdown begins.
    /// Stats and Harper skip `0..content_start_offset` and add this offset back to spans.
    pub content_start_offset: usize,
}

/// Composable style bitflags for raw & rendered Markdown styling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct StyleFlags(u32);

impl StyleFlags {
    pub const NONE: Self = Self(0);
    pub const SYNTAX_MARKER: Self = Self(1 << 0);
    pub const HEADING_MARKER: Self = Self(1 << 1);
    pub const HEADING: Self = Self(1 << 2);
    pub const BOLD: Self = Self(1 << 3);
    pub const ITALIC: Self = Self(1 << 4);
    pub const STRIKETHROUGH: Self = Self(1 << 5);
    pub const INLINE_CODE: Self = Self(1 << 6);
    pub const CODE_BLOCK: Self = Self(1 << 7);
    pub const BLOCKQUOTE: Self = Self(1 << 8);
    pub const LINK_TEXT: Self = Self(1 << 9);
    pub const LINK_URL: Self = Self(1 << 10);
    pub const LIST_MARKER: Self = Self(1 << 11);
    pub const TASK_CHECKED: Self = Self(1 << 12);
    pub const TABLE_BORDER: Self = Self(1 << 13);
    pub const FRONTMATTER: Self = Self(1 << 14);
    pub const AUTOLINK: Self = Self(1 << 15);
    pub const HIGHLIGHT: Self = Self(1 << 16);
    pub const SUPERSCRIPT: Self = Self(1 << 17);
    pub const SUBSCRIPT: Self = Self(1 << 18);
    pub const INLINE_MATH: Self = Self(1 << 19);
    pub const DISPLAY_MATH: Self = Self(1 << 20);
    pub const FOOTNOTE_REF: Self = Self(1 << 21);
    pub const WIKILINK: Self = Self(1 << 22);
    pub const IMAGE_ALT: Self = Self(1 << 23);
    pub const KBD: Self = Self(1 << 24);
    pub const UNDERLINE: Self = Self(1 << 25);
    pub const HTML_COMMENT: Self = Self(1 << 26);
    pub const CALLOUT_TITLE: Self = Self(1 << 27);
    pub const CODE_KEYWORD: Self = Self(1 << 28);
    pub const CODE_STRING: Self = Self(1 << 29);
    pub const CODE_COMMENT: Self = Self(1 << 30);
    pub const CODE_NUMBER: Self = Self(1 << 31);

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }
}

impl std::ops::BitOr for StyleFlags {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl std::ops::BitOrAssign for StyleFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Semantic alert / callout category (GFM Alerts & Obsidian Callouts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub const fn from_gfm(kind: BlockQuoteKind) -> Self {
        match kind {
            BlockQuoteKind::Note => Self::Note,
            BlockQuoteKind::Tip => Self::Tip,
            BlockQuoteKind::Important => Self::Important,
            BlockQuoteKind::Warning => Self::Warning,
            BlockQuoteKind::Caution => Self::Caution,
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        match tag.to_ascii_lowercase().as_str() {
            "note" | "info" | "todo" | "quote" | "cite" => Some(Self::Note),
            "tip" | "hint" | "success" | "check" | "done" | "example" => Some(Self::Tip),
            "important" | "abstract" | "summary" | "tldr" => Some(Self::Important),
            "warning" | "caution-soft" | "attention" | "question" | "help" | "faq" => {
                Some(Self::Warning)
            }
            "caution" | "danger" | "error" | "failure" | "fail" | "bug" => Some(Self::Caution),
            _ => None,
        }
    }

    pub const fn default_title(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Important => "IMPORTANT",
            Self::Warning => "WARNING",
            Self::Caution => "CAUTION",
        }
    }

    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Note => "ℹ",
            Self::Tip => "✦",
            Self::Important => "◈",
            Self::Warning => "▲",
            Self::Caution => "✕",
        }
    }
}

/// Block-level classification of a logical line in the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineKind {
    #[default]
    Normal,
    /// Opening or closing YAML frontmatter `---` / `...` delimiter line.
    FrontmatterDelimiter,
    /// Metadata key/value line inside leading YAML frontmatter.
    FrontmatterBody,
    /// ATX heading (`#`..`######`).
    /// `marker_byte_len` is the byte length of the leading prefix (indent + `#`s + one space)
    /// that hangs into the left margin so heading text aligns with body prose.
    /// Zero when the heading is nested inside a blockquote.
    AtxHeading { level: u8, marker_byte_len: usize },
    /// Setext heading text line (underlined by `===` or `---`).
    SetextHeading { level: u8 },
    /// Setext heading underline (`===` or `---`).
    SetextUnderline,
    /// Opening or closing fenced code block delimiter line.
    CodeFence,
    /// Body line inside a fenced or indented code block.
    CodeBlockBody,
    /// Opening or closing display math `$$` delimiter line.
    MathFence,
    /// Body line inside a `$$ ... $$` display math block.
    MathBlockBody,
    /// Horizontal rule (`---`, `***`, `___`).
    HorizontalRule,
    /// GFM table header row.
    TableHeader,
    /// GFM table alignment delimiter row (`| --- | :---: |`).
    TableDelimiter,
    /// GFM table body row.
    TableRow,
    /// Opening line of a GFM Alert / Callout (`> [!NOTE] ...`).
    CalloutHeader { kind: CalloutKind },
    /// Opening line of a footnote definition (`[^1]: ...`).
    FootnoteDefinition,
    /// Definition list term line.
    DefinitionTerm,
    /// Definition list description line (`: ...`).
    DefinitionDesc,
    /// Reference link definition (`[id]: https://... "title"`).
    LinkReferenceDef,
    /// Standalone image block line (`![alt](path)`).
    StandaloneImage,
}

impl LineKind {
    /// Returns heading level `1..=6` if this line is a heading.
    pub const fn heading_level(self) -> Option<u8> {
        match self {
            Self::AtxHeading { level, .. } | Self::SetextHeading { level } => Some(level),
            _ => None,
        }
    }

    /// Returns the leading byte count to outdent into the left margin (ATX headings only).
    pub const fn heading_outdent_bytes(self) -> usize {
        match self {
            Self::AtxHeading {
                marker_byte_len, ..
            } => marker_byte_len,
            _ => 0,
        }
    }

    /// Whether this line should render with the monospace font family.
    pub const fn uses_monospace(self) -> bool {
        matches!(
            self,
            Self::FrontmatterDelimiter
                | Self::FrontmatterBody
                | Self::CodeFence
                | Self::CodeBlockBody
                | Self::MathFence
                | Self::MathBlockBody
                | Self::TableHeader
                | Self::TableDelimiter
                | Self::TableRow
        )
    }

    /// Whether this line belongs to a code block (fence or body).
    pub const fn is_code_block(self) -> bool {
        matches!(self, Self::CodeFence | Self::CodeBlockBody)
    }

    /// Whether this line belongs to a display math block (`$$ ... $$`).
    pub const fn is_math_block(self) -> bool {
        matches!(self, Self::MathFence | Self::MathBlockBody)
    }

    /// Whether this line belongs to YAML frontmatter.
    pub const fn is_frontmatter(self) -> bool {
        matches!(self, Self::FrontmatterDelimiter | Self::FrontmatterBody)
    }

    /// Whether this line belongs to a GFM table.
    pub const fn is_table(self) -> bool {
        matches!(
            self,
            Self::TableHeader | Self::TableDelimiter | Self::TableRow
        )
    }
}

/// A single pre-flattened, non-overlapping styled byte range within a logical line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StyledRun {
    /// Inclusive byte offset relative to the start of the line.
    pub start: usize,
    /// Exclusive byte offset relative to the start of the line.
    pub end: usize,
    pub flags: StyleFlags,
}

/// Per-line parsed Markdown metadata with O(1) slice indexing into [`MarkdownDocument::runs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineMeta {
    pub kind: LineKind,
    /// Nesting depth of blockquotes covering this line (0 if none).
    pub blockquote_depth: u8,
    pub runs_start: u32,
    pub runs_end: u32,
    /// Hash of `kind`, `blockquote_depth`, and this line's [`StyledRun`] slice
    /// for O(1) style-change detection in the GPUI layout cache.
    pub fingerprint: u64,
}

impl Default for LineMeta {
    fn default() -> Self {
        Self {
            kind: LineKind::Normal,
            blockquote_depth: 0,
            runs_start: 0,
            runs_end: 0,
            fingerprint: 0,
        }
    }
}

/// Column alignment parsed from a GFM table delimiter row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TableAlignment {
    #[default]
    Left,
    Center,
    Right,
}

/// Kind of clickable link target (`Cmd+Click` in editor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LinkKind {
    #[default]
    Url,
    WikiLink,
    Footnote,
}

/// A clickable link mapped into rendered display coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjectedLink {
    /// Display byte range of the visible link text.
    pub display_range: Range<usize>,
    /// Destination URL string, WikiLink note target, or Footnote label.
    pub url: String,
    pub kind: LinkKind,
}

/// A single parsed & rendered cell in a GFM table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableCell {
    /// Raw byte range of the cell's trimmed content relative to its logical line start.
    pub raw_range: Range<usize>,
    /// Rendered display text (inline Markdown syntax markers hidden).
    pub display_text: String,
    /// Non-overlapping styled runs covering `0..display_text.len()`.
    pub runs: Vec<StyledRun>,
    /// Clickable links inside this cell in display byte coordinates.
    pub links: Vec<ProjectedLink>,
}

/// A header or body row of a GFM table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRowData {
    /// Logical line index in the buffer for this row.
    pub line_idx: usize,
    pub is_header: bool,
    pub cells: Vec<TableCell>,
}

/// Parsed GFM table block spanning header, delimiter, and body rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableBlock {
    /// Exclusive logical line range (`start_line..end_line`) covering the entire table.
    pub line_range: Range<usize>,
    pub alignments: Vec<TableAlignment>,
    pub rows: Vec<TableRowData>,
    /// Fingerprint for O(1) rendered table cache validation.
    pub fingerprint: u64,
}

/// Parsed fenced code block metadata for framed rendering & language badges.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CodeBlockSpan {
    /// Exclusive logical line range (`start_line..end_line`).
    pub line_range: Range<usize>,
    pub has_opening_fence: bool,
    pub has_closing_fence: bool,
    pub language: Option<String>,
}

/// Task list checkbox (`- [ ]` / `- [x]`) metadata on a logical line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaskCheckbox {
    pub line_idx: usize,
    /// Line-local byte range of `[ ]` / `[x]` (3 bytes).
    pub bracket_range: Range<usize>,
    /// Document-level byte offset of the inner checkbox character (` `, `x`, or `X`).
    pub doc_check_byte: usize,
    pub checked: bool,
}

/// Link span metadata on a logical line for `Cmd+Click` navigation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineLink {
    pub line_idx: usize,
    /// Line-local raw byte range of the visible clickable label/URL.
    pub text_range: Range<usize>,
    /// Line-local raw byte range of the full link construct on this line.
    pub full_range: Range<usize>,
    pub url: String,
    pub kind: LinkKind,
}

/// Parsed GFM Alert / Callout block (`> [!NOTE] ...`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CalloutBlock {
    pub line_range: Range<usize>,
    pub kind: CalloutKind,
    pub title: String,
}

/// Parsed display math block (`$$ ... $$`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MathBlockSpan {
    pub line_range: Range<usize>,
    pub has_open_delim: bool,
    pub has_close_delim: bool,
}

/// Parsed footnote definition anchor (`[^label]: ...`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FootnoteDefSpan {
    pub label: String,
    pub line_idx: usize,
    pub byte_offset: usize,
}

/// Parsed Markdown image (`![alt](url)`) metadata on a logical line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineImage {
    pub line_idx: usize,
    pub alt: String,
    pub url: String,
    pub full_range: Range<usize>,
    pub is_standalone: bool,
}

/// Parsed CommonMark + GFM + extended Markdown + YAML frontmatter representation of a document.
#[derive(Debug, Clone)]
pub struct MarkdownDocument {
    revision: u64,
    frontmatter: Option<FrontmatterSpan>,
    frontmatter_summary: Option<String>,
    lines: Vec<LineMeta>,
    runs: Vec<StyledRun>,
    tables: Vec<TableBlock>,
    code_blocks: Vec<CodeBlockSpan>,
    task_checkboxes: Vec<TaskCheckbox>,
    links: Vec<LineLink>,
    callouts: Vec<CalloutBlock>,
    math_blocks: Vec<MathBlockSpan>,
    footnote_defs: Vec<FootnoteDefSpan>,
    images: Vec<LineImage>,
}

impl Default for MarkdownDocument {
    fn default() -> Self {
        Self::parse("", 0)
    }
}

impl MarkdownDocument {
    /// Parse a full UTF-8 Markdown string and stamp it with `revision`.
    pub fn parse(text: &str, revision: u64) -> Self {
        let line_ranges = compute_line_ranges(text);
        let line_count = line_ranges.len();

        let frontmatter = scan_frontmatter_with_lines(text, &line_ranges);
        let content_start = frontmatter
            .as_ref()
            .map(|fm| fm.content_start_offset)
            .unwrap_or(0);

        let mut line_kinds = vec![LineKind::Normal; line_count];
        let mut blockquote_depths = vec![0u8; line_count];
        let mut doc_spans: Vec<(Range<usize>, StyleFlags)> = Vec::new();
        let mut code_blocks: Vec<CodeBlockSpan> = Vec::new();
        let mut task_checkboxes: Vec<TaskCheckbox> = Vec::new();
        let mut links: Vec<LineLink> = Vec::new();
        let mut callouts: Vec<CalloutBlock> = Vec::new();
        let mut math_blocks: Vec<MathBlockSpan> = Vec::new();
        let mut footnote_defs: Vec<FootnoteDefSpan> = Vec::new();
        let mut images: Vec<LineImage> = Vec::new();
        let mut inline_code_ranges: Vec<Range<usize>> = Vec::new();
        let mut inline_math_ranges: Vec<Range<usize>> = Vec::new();
        let mut html_tag_stack: Vec<(HtmlInlineTag, usize)> = Vec::new();

        // 1. Mark YAML frontmatter lines & spans.
        let frontmatter_summary = frontmatter
            .as_ref()
            .map(|fm| summarize_frontmatter(text, &line_ranges, fm));
        if let Some(fm) = &frontmatter {
            for line_idx in fm.line_range.clone() {
                if line_idx == fm.line_range.start || line_idx + 1 == fm.line_range.end {
                    line_kinds[line_idx] = LineKind::FrontmatterDelimiter;
                    let content_range = line_ranges[line_idx].content.clone();
                    if !content_range.is_empty() {
                        doc_spans.push((
                            content_range,
                            StyleFlags::FRONTMATTER | StyleFlags::SYNTAX_MARKER,
                        ));
                    }
                } else {
                    line_kinds[line_idx] = LineKind::FrontmatterBody;
                    let content_range = line_ranges[line_idx].content.clone();
                    if !content_range.is_empty() {
                        doc_spans.push((content_range, StyleFlags::FRONTMATTER));
                    }
                }
            }
        }

        // 2. Parse body Markdown via pulldown-cmark (CommonMark + GFM + extended Markdown).
        let body = &text[content_start..];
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

        struct LinkFrame {
            doc_range: Range<usize>,
            link_type: LinkType,
            dest_url: String,
            is_image: bool,
            max_child_end: usize,
        }

        struct TableFrame {
            alignments: Vec<TableAlignment>,
            header_lines: Vec<usize>,
            delimiter_line: Option<usize>,
            body_lines: Vec<usize>,
            header_end_line: Option<usize>,
            delimiter_marked: bool,
        }

        let mut link_stack: Vec<LinkFrame> = Vec::new();
        let mut table_stack: Vec<TableFrame> = Vec::new();
        let mut completed_tables: Vec<TableFrame> = Vec::new();
        let mut heading_stack: Vec<(Range<usize>, u8)> = Vec::new();
        let mut in_table_head = false;

        let parser = Parser::new_ext(body, options).into_offset_iter();

        for (event, rel_range) in parser {
            let doc_range = (rel_range.start + content_start)..(rel_range.end + content_start);

            // Track inner child extent for active links/images to accurately split `[text](url)`.
            if !matches!(
                event,
                Event::Start(Tag::Link { .. } | Tag::Image { .. })
                    | Event::End(TagEnd::Link | TagEnd::Image)
            ) && let Some(frame) = link_stack.last_mut()
                && doc_range.end <= frame.doc_range.end
            {
                frame.max_child_end = frame.max_child_end.max(doc_range.end);
            }

            match event {
                Event::Start(Tag::BlockQuote(bq_kind)) => {
                    let (start_line, end_line) =
                        range_to_line_span(&line_ranges, doc_range.clone());
                    for depth in &mut blockquote_depths[start_line..end_line] {
                        *depth = depth.saturating_add(1);
                    }
                    // Detect GFM Alerts (`> [!NOTE]`) or Obsidian-style callouts (`> [!tip] Title`).
                    if start_line < line_count {
                        let first_content = line_ranges[start_line].content.clone();
                        let first_line = &text[first_content.clone()];
                        if let Some((callout_kind, title, tag_local_range)) =
                            parse_callout_header(first_line, bq_kind)
                        {
                            line_kinds[start_line] = LineKind::CalloutHeader { kind: callout_kind };
                            let doc_tag_start = first_content.start + tag_local_range.start;
                            let doc_tag_end = first_content.start + tag_local_range.end;
                            doc_spans.push((doc_tag_start..doc_tag_end, StyleFlags::CALLOUT_TITLE));
                            if doc_tag_end < first_content.end {
                                doc_spans.push((
                                    doc_tag_end..first_content.end,
                                    StyleFlags::CALLOUT_TITLE | StyleFlags::BOLD,
                                ));
                            }
                            callouts.push(CalloutBlock {
                                line_range: start_line..end_line,
                                kind: callout_kind,
                                title,
                            });
                        }
                    }
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    heading_stack.push((doc_range, heading_level_to_u8(level)));
                }
                Event::End(TagEnd::Heading(_)) => {
                    if let Some((h_range, level)) = heading_stack.pop() {
                        process_heading(
                            text,
                            &line_ranges,
                            h_range,
                            level,
                            &blockquote_depths,
                            &mut line_kinds,
                            &mut doc_spans,
                        );
                    }
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    process_code_block(
                        text,
                        &line_ranges,
                        doc_range,
                        &kind,
                        &mut line_kinds,
                        &mut doc_spans,
                        &mut code_blocks,
                    );
                }
                Event::Rule => {
                    let (start_line, end_line) =
                        range_to_line_span(&line_ranges, doc_range.clone());
                    for line_idx in start_line..end_line {
                        line_kinds[line_idx] = LineKind::HorizontalRule;
                        let content = line_ranges[line_idx].content.clone();
                        if !content.is_empty() {
                            doc_spans.push((content, StyleFlags::SYNTAX_MARKER));
                        }
                    }
                }
                Event::Start(Tag::Item) => {
                    let start_line = byte_to_line_idx(&line_ranges, doc_range.start);
                    if let Some(marker_range) =
                        find_list_marker_on_line(text, &line_ranges[start_line].content)
                    {
                        doc_spans.push((marker_range, StyleFlags::LIST_MARKER));
                    }
                }
                Event::TaskListMarker(checked) => {
                    if doc_range.end <= text.len() && doc_range.len() >= 3 {
                        let s = &text[doc_range.clone()];
                        if s.starts_with('[') && s.ends_with(']') {
                            doc_spans.push((
                                doc_range.start..doc_range.start + 1,
                                StyleFlags::SYNTAX_MARKER,
                            ));
                            let mut inner_flags = StyleFlags::LIST_MARKER;
                            if checked {
                                inner_flags |= StyleFlags::TASK_CHECKED;
                            }
                            doc_spans.push((doc_range.start + 1..doc_range.end - 1, inner_flags));
                            doc_spans.push((
                                doc_range.end - 1..doc_range.end,
                                StyleFlags::SYNTAX_MARKER,
                            ));
                            let line_idx = byte_to_line_idx(&line_ranges, doc_range.start);
                            let line_start = line_ranges[line_idx].content.start;
                            if doc_range.start >= line_start
                                && doc_range.end <= line_ranges[line_idx].content.end
                                && doc_range.len() == 3
                            {
                                task_checkboxes.push(TaskCheckbox {
                                    line_idx,
                                    bracket_range: (doc_range.start - line_start)
                                        ..(doc_range.end - line_start),
                                    doc_check_byte: doc_range.start + 1,
                                    checked,
                                });
                            }
                        }
                    }
                }
                Event::Start(Tag::Emphasis) => {
                    add_delimited_inline_span(
                        text,
                        doc_range,
                        1,
                        StyleFlags::ITALIC,
                        &mut doc_spans,
                    );
                }
                Event::Start(Tag::Strong) => {
                    add_delimited_inline_span(text, doc_range, 2, StyleFlags::BOLD, &mut doc_spans);
                }
                Event::Start(Tag::Strikethrough) => {
                    let delim_len = count_matching_edges(text, &doc_range, b'~').clamp(1, 2);
                    let flag = if delim_len == 1
                        && doc_range.len() > 2
                        && !text[(doc_range.start + 1)..(doc_range.end - 1)]
                            .chars()
                            .any(char::is_whitespace)
                    {
                        StyleFlags::SUBSCRIPT
                    } else {
                        StyleFlags::STRIKETHROUGH
                    };
                    add_delimited_inline_span(text, doc_range, delim_len, flag, &mut doc_spans);
                }
                Event::Start(Tag::Superscript) => {
                    add_delimited_inline_span(
                        text,
                        doc_range,
                        1,
                        StyleFlags::SUPERSCRIPT,
                        &mut doc_spans,
                    );
                }
                Event::Start(Tag::Subscript) => {
                    add_delimited_inline_span(
                        text,
                        doc_range,
                        1,
                        StyleFlags::SUBSCRIPT,
                        &mut doc_spans,
                    );
                }
                Event::InlineMath(_) => {
                    inline_math_ranges.push(doc_range.clone());
                    let delim_len = count_matching_edges(text, &doc_range, b'$').clamp(1, 2);
                    if delim_len > 0 && doc_range.len() >= delim_len * 2 {
                        let open_end = doc_range.start + delim_len;
                        let close_start = doc_range.end - delim_len;
                        doc_spans.push((
                            doc_range.start..open_end,
                            StyleFlags::INLINE_MATH | StyleFlags::SYNTAX_MARKER,
                        ));
                        if open_end < close_start {
                            doc_spans.push((open_end..close_start, StyleFlags::INLINE_MATH));
                        }
                        doc_spans.push((
                            close_start..doc_range.end,
                            StyleFlags::INLINE_MATH | StyleFlags::SYNTAX_MARKER,
                        ));
                    } else if !doc_range.is_empty() {
                        doc_spans.push((doc_range, StyleFlags::INLINE_MATH));
                    }
                }
                Event::DisplayMath(_) => {
                    process_display_math(
                        text,
                        &line_ranges,
                        doc_range,
                        &mut line_kinds,
                        &mut doc_spans,
                        &mut math_blocks,
                    );
                }
                Event::FootnoteReference(label) => {
                    process_footnote_reference(
                        text,
                        &line_ranges,
                        doc_range,
                        &label,
                        &mut doc_spans,
                        &mut links,
                    );
                }
                Event::Start(Tag::FootnoteDefinition(label)) => {
                    process_footnote_definition(
                        text,
                        &line_ranges,
                        doc_range,
                        &label,
                        &mut line_kinds,
                        &mut doc_spans,
                        &mut footnote_defs,
                    );
                }
                Event::Start(Tag::DefinitionListTitle) => {
                    let (start_line, end_line) =
                        range_to_line_span(&line_ranges, doc_range.clone());
                    for line_idx in start_line..end_line {
                        if line_kinds[line_idx] == LineKind::Normal {
                            line_kinds[line_idx] = LineKind::DefinitionTerm;
                        }
                        let c = line_ranges[line_idx].content.clone();
                        if !c.is_empty() {
                            doc_spans.push((c, StyleFlags::BOLD));
                        }
                    }
                }
                Event::Start(Tag::DefinitionListDefinition) => {
                    let start_line = byte_to_line_idx(&line_ranges, doc_range.start);
                    if start_line < line_count && line_kinds[start_line] == LineKind::Normal {
                        line_kinds[start_line] = LineKind::DefinitionDesc;
                        let content = &line_ranges[start_line].content;
                        let line_bytes = text[content.clone()].as_bytes();
                        let mut i = skip_blockquote_prefix_bytes(line_bytes);
                        while i < line_bytes.len()
                            && (line_bytes[i] == b' ' || line_bytes[i] == b'\t')
                        {
                            i += 1;
                        }
                        if i < line_bytes.len() && line_bytes[i] == b':' {
                            let end_mark = if i + 1 < line_bytes.len()
                                && (line_bytes[i + 1] == b' ' || line_bytes[i + 1] == b'\t')
                            {
                                i + 2
                            } else {
                                i + 1
                            };
                            doc_spans.push((
                                (content.start + i)..(content.start + end_mark),
                                StyleFlags::LIST_MARKER | StyleFlags::SYNTAX_MARKER,
                            ));
                        }
                    }
                }
                Event::InlineHtml(html) | Event::Html(html) => {
                    process_html_event(text, doc_range, &html, &mut html_tag_stack, &mut doc_spans);
                }
                Event::Code(_) => {
                    inline_code_ranges.push(doc_range.clone());
                    let delim_len = count_matching_edges(text, &doc_range, b'`');
                    if delim_len > 0 && doc_range.len() >= delim_len * 2 {
                        let open_end = doc_range.start + delim_len;
                        let close_start = doc_range.end - delim_len;
                        // CommonMark: one space on each side is padding (not content) when the
                        // span both starts and ends with a space and is not entirely spaces.
                        let (content_start, content_end) =
                            inline_code_content_bounds(&text[open_end..close_start], open_end);
                        doc_spans.push((
                            doc_range.start..content_start,
                            StyleFlags::INLINE_CODE | StyleFlags::SYNTAX_MARKER,
                        ));
                        if content_start < content_end {
                            doc_spans.push((content_start..content_end, StyleFlags::INLINE_CODE));
                        }
                        doc_spans.push((
                            content_end..doc_range.end,
                            StyleFlags::INLINE_CODE | StyleFlags::SYNTAX_MARKER,
                        ));
                    } else if !doc_range.is_empty() {
                        doc_spans.push((doc_range, StyleFlags::INLINE_CODE));
                    }
                }
                Event::HardBreak => {
                    // Hard break markers (`\` or 2+ trailing spaces) are syntax, not text.
                    let line_rel = &text[doc_range.clone()];
                    let mut marker_end =
                        doc_range.start + line_rel.find('\n').unwrap_or(line_rel.len());
                    if marker_end > doc_range.start && text.as_bytes()[marker_end - 1] == b'\r' {
                        marker_end -= 1;
                    }
                    if marker_end > doc_range.start {
                        doc_spans.push((doc_range.start..marker_end, StyleFlags::SYNTAX_MARKER));
                    }
                }
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }) => {
                    let min_inner = (doc_range.start + 1).min(doc_range.end);
                    link_stack.push(LinkFrame {
                        doc_range,
                        link_type,
                        dest_url: dest_url.to_string(),
                        is_image: false,
                        max_child_end: min_inner,
                    });
                }
                Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    ..
                }) => {
                    let min_inner = (doc_range.start + 2).min(doc_range.end);
                    link_stack.push(LinkFrame {
                        doc_range,
                        link_type,
                        dest_url: dest_url.to_string(),
                        is_image: true,
                        max_child_end: min_inner,
                    });
                }
                Event::End(TagEnd::Link | TagEnd::Image) => {
                    if let Some(frame) = link_stack.pop() {
                        process_link_or_image(
                            text,
                            &line_ranges,
                            frame.doc_range,
                            frame.link_type,
                            &frame.dest_url,
                            frame.is_image,
                            frame.max_child_end,
                            &blockquote_depths,
                            &mut line_kinds,
                            &mut doc_spans,
                            &mut links,
                            &mut images,
                        );
                    }
                }
                Event::Start(Tag::Table(alignments)) => {
                    let mapped = alignments
                        .into_iter()
                        .map(|a| match a {
                            Alignment::None | Alignment::Left => TableAlignment::Left,
                            Alignment::Center => TableAlignment::Center,
                            Alignment::Right => TableAlignment::Right,
                        })
                        .collect();
                    table_stack.push(TableFrame {
                        alignments: mapped,
                        header_lines: Vec::new(),
                        delimiter_line: None,
                        body_lines: Vec::new(),
                        header_end_line: None,
                        delimiter_marked: false,
                    });
                }
                Event::Start(Tag::TableHead) => {
                    in_table_head = true;
                    let (start_line, end_line) =
                        range_to_line_span(&line_ranges, doc_range.clone());
                    for line_idx in start_line..end_line {
                        line_kinds[line_idx] = LineKind::TableHeader;
                        mark_table_pipes(
                            text,
                            &line_ranges[line_idx].content,
                            true,
                            &mut doc_spans,
                        );
                        if let Some(tf) = table_stack.last_mut()
                            && !tf.header_lines.contains(&line_idx)
                        {
                            tf.header_lines.push(line_idx);
                        }
                    }
                    if let Some(tf) = table_stack.last_mut() {
                        tf.header_end_line = Some(end_line);
                    }
                }
                Event::End(TagEnd::TableHead) => {
                    in_table_head = false;
                    // Immediately following the header row is the GFM delimiter row (`| --- | --- |`).
                    if let Some(tf) = table_stack.last_mut()
                        && let Some(delim_line) = tf.header_end_line
                        && delim_line < line_count
                        && !tf.delimiter_marked
                    {
                        line_kinds[delim_line] = LineKind::TableDelimiter;
                        let content = line_ranges[delim_line].content.clone();
                        if !content.is_empty() {
                            doc_spans.push((
                                content,
                                StyleFlags::TABLE_BORDER | StyleFlags::SYNTAX_MARKER,
                            ));
                        }
                        tf.delimiter_line = Some(delim_line);
                        tf.delimiter_marked = true;
                    }
                }
                Event::Start(Tag::TableRow) => {
                    if !in_table_head {
                        let (start_line, end_line) =
                            range_to_line_span(&line_ranges, doc_range.clone());
                        for line_idx in start_line..end_line {
                            line_kinds[line_idx] = LineKind::TableRow;
                            mark_table_pipes(
                                text,
                                &line_ranges[line_idx].content,
                                false,
                                &mut doc_spans,
                            );
                            if let Some(tf) = table_stack.last_mut()
                                && !tf.body_lines.contains(&line_idx)
                            {
                                tf.body_lines.push(line_idx);
                            }
                        }
                    }
                }
                Event::End(TagEnd::Table) => {
                    if let Some(tf) = table_stack.pop() {
                        completed_tables.push(tf);
                    }
                }
                _ => {}
            }
        }

        // 3. Add blockquote `>` syntax markers and `BLOCKQUOTE` text spans for all quoted lines.
        for (line_idx, &depth) in blockquote_depths.iter().enumerate() {
            if depth > 0 {
                let content = line_ranges[line_idx].content.clone();
                if !content.is_empty() {
                    let after_markers =
                        mark_blockquote_markers(text, &content, depth, &mut doc_spans);
                    if after_markers < content.end {
                        doc_spans.push((after_markers..content.end, StyleFlags::BLOCKQUOTE));
                    }
                }
            }
        }

        // 3b. Lightweight syntax highlighting inside fenced code blocks with a known language.
        for cb in &code_blocks {
            if let Some(lang) = cb.language.as_deref() {
                for line_idx in cb.line_range.clone() {
                    if line_kinds[line_idx] == LineKind::CodeBlockBody {
                        let c = &line_ranges[line_idx].content;
                        if !c.is_empty() {
                            tokenize_code_line(
                                &text[c.clone()],
                                c.start,
                                Some(lang),
                                &mut doc_spans,
                            );
                        }
                    }
                }
            }
        }

        // 3c. Extended Markdown post-passes (reference link defs, ==highlight==, bare URLs, escapes).
        let mut excluded_inline: Vec<Range<usize>> =
            Vec::with_capacity(inline_code_ranges.len() + inline_math_ranges.len());
        excluded_inline.extend(inline_code_ranges);
        excluded_inline.extend(inline_math_ranges);
        excluded_inline.sort_unstable_by_key(|r| r.start);

        scan_reference_link_defs(
            text,
            &line_ranges,
            &mut line_kinds,
            &mut doc_spans,
            &mut links,
        );
        scan_highlights(
            text,
            &line_ranges,
            &line_kinds,
            &excluded_inline,
            &mut doc_spans,
        );
        scan_super_subscripts(
            text,
            &line_ranges,
            &line_kinds,
            &excluded_inline,
            &mut doc_spans,
        );
        scan_bare_urls(
            text,
            &line_ranges,
            &line_kinds,
            &excluded_inline,
            &mut doc_spans,
            &mut links,
        );
        scan_backslash_escapes(
            text,
            &line_ranges,
            &line_kinds,
            &excluded_inline,
            &mut doc_spans,
        );

        // 4. Flatten document-level spans into per-line contiguous, non-overlapping StyledRuns.
        let (lines, runs) = flatten_spans_by_line(
            &line_ranges,
            &line_kinds,
            &blockquote_depths,
            &mut doc_spans,
        );

        code_blocks.sort_unstable_by_key(|cb| cb.line_range.start);
        task_checkboxes.sort_unstable_by_key(|tc| tc.line_idx);
        task_checkboxes.dedup_by_key(|tc| tc.line_idx);
        links.sort_unstable_by_key(|l| (l.line_idx, l.text_range.start));
        callouts.sort_unstable_by_key(|c| c.line_range.start);
        math_blocks.sort_unstable_by_key(|m| m.line_range.start);
        footnote_defs
            .sort_unstable_by(|a, b| a.label.cmp(&b.label).then(a.line_idx.cmp(&b.line_idx)));
        images.sort_unstable_by_key(|img| (img.line_idx, img.full_range.start));

        // 5. Finalize parsed GFM tables with pre-projected cell runs and links.
        let mut tables: Vec<TableBlock> = completed_tables
            .into_iter()
            .filter_map(|tf| {
                build_table_block(
                    text,
                    &line_ranges,
                    &lines,
                    &runs,
                    &links,
                    tf.alignments,
                    &tf.header_lines,
                    tf.delimiter_line,
                    &tf.body_lines,
                )
            })
            .collect();
        tables.sort_unstable_by_key(|t| t.line_range.start);

        Self {
            revision,
            frontmatter,
            frontmatter_summary,
            lines,
            runs,
            tables,
            code_blocks,
            task_checkboxes,
            links,
            callouts,
            math_blocks,
            footnote_defs,
            images,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn frontmatter(&self) -> Option<&FrontmatterSpan> {
        self.frontmatter.as_ref()
    }

    /// Compact summary label for collapsed YAML frontmatter in rendered mode.
    pub fn frontmatter_summary(&self) -> Option<&str> {
        self.frontmatter_summary.as_deref()
    }

    /// Byte offset where body Markdown starts (0 when no YAML frontmatter is present).
    pub fn content_start_offset(&self) -> usize {
        self.frontmatter
            .as_ref()
            .map(|fm| fm.content_start_offset)
            .unwrap_or(0)
    }

    pub fn len_lines(&self) -> usize {
        self.lines.len()
    }

    pub fn line_meta(&self, line_idx: usize) -> LineMeta {
        self.lines.get(line_idx).copied().unwrap_or_default()
    }

    /// O(1) access to the pre-flattened, non-overlapping styled runs for `line_idx`.
    pub fn line_runs(&self, line_idx: usize) -> &[StyledRun] {
        let Some(meta) = self.lines.get(line_idx) else {
            return &[];
        };
        &self.runs[meta.runs_start as usize..meta.runs_end as usize]
    }

    /// All parsed GFM tables sorted by starting logical line.
    pub fn tables(&self) -> &[TableBlock] {
        &self.tables
    }

    /// O(log T) lookup for the GFM table containing `line_idx`, if any.
    pub fn table_at_line(&self, line_idx: usize) -> Option<&TableBlock> {
        let idx = self
            .tables
            .partition_point(|t| t.line_range.start <= line_idx);
        if idx == 0 {
            return None;
        }
        let candidate = &self.tables[idx - 1];
        candidate
            .line_range
            .contains(&line_idx)
            .then_some(candidate)
    }

    /// O(log C) lookup for the fenced code block containing `line_idx`, if any.
    pub fn code_block_at_line(&self, line_idx: usize) -> Option<&CodeBlockSpan> {
        let idx = self
            .code_blocks
            .partition_point(|cb| cb.line_range.start <= line_idx);
        if idx == 0 {
            return None;
        }
        let candidate = &self.code_blocks[idx - 1];
        candidate
            .line_range
            .contains(&line_idx)
            .then_some(candidate)
    }

    /// O(log K) lookup for a task list checkbox on `line_idx`, if any.
    pub fn task_checkbox_on_line(&self, line_idx: usize) -> Option<TaskCheckbox> {
        self.task_checkboxes
            .binary_search_by_key(&line_idx, |tc| tc.line_idx)
            .ok()
            .map(|i| self.task_checkboxes[i].clone())
    }

    /// O(log M) slice of parsed links appearing on `line_idx`.
    pub fn links_on_line(&self, line_idx: usize) -> &[LineLink] {
        let start = self.links.partition_point(|l| l.line_idx < line_idx);
        let end = self.links.partition_point(|l| l.line_idx <= line_idx);
        &self.links[start..end]
    }

    /// O(log K) lookup for the GFM Alert / Callout block containing `line_idx`, if any.
    pub fn callout_at_line(&self, line_idx: usize) -> Option<&CalloutBlock> {
        let idx = self
            .callouts
            .partition_point(|c| c.line_range.start <= line_idx);
        if idx == 0 {
            return None;
        }
        let candidate = &self.callouts[idx - 1];
        candidate
            .line_range
            .contains(&line_idx)
            .then_some(candidate)
    }

    /// All parsed display math blocks sorted by starting logical line.
    pub fn math_blocks(&self) -> &[MathBlockSpan] {
        &self.math_blocks
    }

    /// O(log M) lookup for the display math block containing `line_idx`, if any.
    pub fn math_block_at_line(&self, line_idx: usize) -> Option<&MathBlockSpan> {
        let idx = self
            .math_blocks
            .partition_point(|m| m.line_range.start <= line_idx);
        if idx == 0 {
            return None;
        }
        let candidate = &self.math_blocks[idx - 1];
        candidate
            .line_range
            .contains(&line_idx)
            .then_some(candidate)
    }

    /// Lookup a footnote definition by its label (e.g. `"1"` or `"note"`).
    pub fn footnote_def(&self, label: &str) -> Option<&FootnoteDefSpan> {
        self.footnote_defs
            .iter()
            .find(|def| def.label.eq_ignore_ascii_case(label))
    }

    /// All parsed footnote definitions.
    pub fn footnote_defs(&self) -> &[FootnoteDefSpan] {
        &self.footnote_defs
    }

    /// O(log I) lookup for the first image on `line_idx`, if any.
    pub fn image_on_line(&self, line_idx: usize) -> Option<&LineImage> {
        let idx = self.images.partition_point(|img| img.line_idx < line_idx);
        self.images.get(idx).filter(|img| img.line_idx == line_idx)
    }
}

/// Document-ID and revision-keyed cache that reparses Markdown whenever the active
/// document swaps or `buffer.revision()` changes.
#[derive(Debug, Clone)]
pub struct MarkdownCache {
    doc: MarkdownDocument,
    doc_id: u64,
    initialized: bool,
}

impl Default for MarkdownCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownCache {
    pub fn new() -> Self {
        Self {
            doc: MarkdownDocument::default(),
            doc_id: 0,
            initialized: false,
        }
    }

    /// Force the next [`Self::sync`] call to reparse unconditionally.
    pub fn invalidate(&mut self) {
        self.initialized = false;
    }

    /// Ensure the cached [`MarkdownDocument`] matches both `buffer.doc_id()` and `buffer.revision()`.
    /// Returns `true` if a reparse occurred.
    pub fn sync(&mut self, buffer: &TextBuffer) -> bool {
        if self.initialized
            && self.doc_id == buffer.doc_id()
            && self.doc.revision() == buffer.revision()
        {
            return false;
        }
        let text = buffer.text();
        self.doc = MarkdownDocument::parse(&text, buffer.revision());
        self.doc_id = buffer.doc_id();
        self.initialized = true;
        true
    }

    pub fn document(&self) -> &MarkdownDocument {
        &self.doc
    }
}

/// Scan leading YAML frontmatter directly from a document string.
/// Useful for Stats and Harper proofing without running a full Markdown parse.
pub fn scan_frontmatter(text: &str) -> Option<FrontmatterSpan> {
    let line_ranges = compute_line_ranges(text);
    scan_frontmatter_with_lines(text, &line_ranges)
}

#[derive(Debug, Clone)]
struct LineRange {
    /// Full byte range of the line including trailing `\n` / `\r\n`.
    full: Range<usize>,
    /// Content byte range of the line excluding trailing `\n` / `\r\n`.
    content: Range<usize>,
}

fn compute_line_ranges(text: &str) -> Vec<LineRange> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0usize;

    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let content_end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            ranges.push(LineRange {
                full: start..(i + 1),
                content: start..content_end,
            });
            start = i + 1;
        }
    }

    // Match ropey's line count semantics: a trailing newline adds a final empty line,
    // and an empty document still has 1 empty line (index 0).
    let content_end = if bytes.len() > start && bytes[bytes.len() - 1] == b'\r' {
        bytes.len() - 1
    } else {
        bytes.len()
    };
    ranges.push(LineRange {
        full: start..bytes.len(),
        content: start..content_end,
    });

    ranges
}

fn scan_frontmatter_with_lines(text: &str, line_ranges: &[LineRange]) -> Option<FrontmatterSpan> {
    if line_ranges.len() < 2 {
        return None;
    }
    let first = &text[line_ranges[0].content.clone()];
    if !is_yaml_opening_delimiter(first) {
        return None;
    }
    for (line_idx, lr) in line_ranges.iter().enumerate().skip(1) {
        let line = &text[lr.content.clone()];
        if is_yaml_closing_delimiter(line) {
            let end_byte = lr.full.end;
            return Some(FrontmatterSpan {
                byte_range: 0..end_byte,
                line_range: 0..(line_idx + 1),
                content_start_offset: end_byte,
            });
        }
    }
    None
}

fn is_yaml_opening_delimiter(line: &str) -> bool {
    line.strip_prefix("---")
        .is_some_and(|rest| rest.bytes().all(|b| b == b' ' || b == b'\t'))
}

fn is_yaml_closing_delimiter(line: &str) -> bool {
    line.strip_prefix("---")
        .or_else(|| line.strip_prefix("..."))
        .is_some_and(|rest| rest.bytes().all(|b| b == b' ' || b == b'\t'))
}

fn heading_level_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn byte_to_line_idx(line_ranges: &[LineRange], byte_offset: usize) -> usize {
    if line_ranges.is_empty() {
        return 0;
    }
    let idx = line_ranges.partition_point(|lr| lr.full.end <= byte_offset);
    idx.min(line_ranges.len() - 1)
}

fn range_to_line_span(line_ranges: &[LineRange], range: Range<usize>) -> (usize, usize) {
    if line_ranges.is_empty() || range.is_empty() {
        let l = byte_to_line_idx(line_ranges, range.start);
        return (l, (l + 1).min(line_ranges.len()));
    }
    let start_line = byte_to_line_idx(line_ranges, range.start);
    let end_last = byte_to_line_idx(line_ranges, range.end.saturating_sub(1));
    (start_line, (end_last + 1).min(line_ranges.len()))
}

fn process_heading(
    text: &str,
    line_ranges: &[LineRange],
    doc_range: Range<usize>,
    level: u8,
    blockquote_depths: &[u8],
    line_kinds: &mut [LineKind],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    let (start_line, end_line) = range_to_line_span(line_ranges, doc_range.clone());
    let first_content = line_ranges[start_line].content.clone();
    let first_str = &text[first_content.clone()];

    // Check if ATX heading (optional blockquote prefixes, optional 0-3 spaces, 1..=6 `#`).
    let bytes = first_str.as_bytes();
    let mut i = skip_blockquote_prefix_bytes(bytes);
    let after_bq = i;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    let hash_start = i;
    while i < bytes.len() && bytes[i] == b'#' {
        i += 1;
    }
    let hash_count = i - hash_start;
    let is_atx = (1..=6).contains(&hash_count)
        && (i == bytes.len() || bytes[i] == b' ' || bytes[i] == b'\t');

    if is_atx {
        // Include at most one space/tab after `#` in the outdented marker prefix
        // so heading text begins right at `prose_origin_x` while extra spaces remain editable.
        let marker_end_local = if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
            i + 1
        } else {
            i
        };

        // Only outdent into the left margin when the heading is not inside a blockquote.
        let outdent_bytes = if blockquote_depths[start_line] == 0 && after_bq == 0 {
            marker_end_local
        } else {
            0
        };

        line_kinds[start_line] = LineKind::AtxHeading {
            level,
            marker_byte_len: outdent_bytes,
        };

        let marker_doc_start = first_content.start + hash_start;
        let marker_doc_end = first_content.start + marker_end_local;
        doc_spans.push((
            marker_doc_start..marker_doc_end,
            StyleFlags::HEADING_MARKER | StyleFlags::SYNTAX_MARKER,
        ));

        // Optional closing `#` sequence (CommonMark ATX closing hashes).
        let mut content_end_local = bytes.len();
        let trimmed_end = bytes
            .iter()
            .rposition(|&b| b != b' ' && b != b'\t')
            .map(|p| p + 1)
            .unwrap_or(marker_end_local);
        if trimmed_end > marker_end_local {
            let mut k = trimmed_end;
            while k > marker_end_local && bytes[k - 1] == b'#' {
                k -= 1;
            }
            if k < trimmed_end
                && (k == marker_end_local || bytes[k - 1] == b' ' || bytes[k - 1] == b'\t')
            {
                content_end_local = k;
                doc_spans.push((
                    (first_content.start + k)..(first_content.start + trimmed_end),
                    StyleFlags::HEADING_MARKER | StyleFlags::SYNTAX_MARKER,
                ));
            }
        }

        if marker_end_local < content_end_local {
            doc_spans.push((
                (first_content.start + marker_end_local)..(first_content.start + content_end_local),
                StyleFlags::HEADING,
            ));
        }
    } else {
        // Setext heading: all lines before the final underline line are heading text;
        // the final line (`===` or `---`) is the underline.
        let underline_line = end_line.saturating_sub(1);
        for line_idx in start_line..underline_line {
            line_kinds[line_idx] = LineKind::SetextHeading { level };
            let c = line_ranges[line_idx].content.clone();
            if !c.is_empty() {
                doc_spans.push((c, StyleFlags::HEADING));
            }
        }
        if underline_line >= start_line && underline_line < line_kinds.len() {
            line_kinds[underline_line] = LineKind::SetextUnderline;
            let c = line_ranges[underline_line].content.clone();
            if !c.is_empty() {
                doc_spans.push((c, StyleFlags::HEADING_MARKER | StyleFlags::SYNTAX_MARKER));
            }
        }
    }
}

fn process_code_block(
    text: &str,
    line_ranges: &[LineRange],
    doc_range: Range<usize>,
    kind: &CodeBlockKind<'_>,
    line_kinds: &mut [LineKind],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
    code_blocks: &mut Vec<CodeBlockSpan>,
) {
    let (start_line, end_line) = range_to_line_span(line_ranges, doc_range);
    match kind {
        CodeBlockKind::Fenced(info) => {
            if start_line < end_line {
                // Opening fence line.
                line_kinds[start_line] = LineKind::CodeFence;
                let open_content = line_ranges[start_line].content.clone();
                if !open_content.is_empty() {
                    doc_spans.push((
                        open_content,
                        StyleFlags::CODE_BLOCK | StyleFlags::SYNTAX_MARKER,
                    ));
                }

                // Check whether the final line in the range is a closing fence.
                let last_line = end_line - 1;
                let has_closing_fence = last_line > start_line
                    && is_closing_code_fence(&text[line_ranges[last_line].content.clone()]);

                let body_end = if has_closing_fence {
                    last_line
                } else {
                    end_line
                };

                for line_idx in (start_line + 1)..body_end {
                    line_kinds[line_idx] = LineKind::CodeBlockBody;
                    let c = line_ranges[line_idx].content.clone();
                    if !c.is_empty() {
                        doc_spans.push((c, StyleFlags::CODE_BLOCK));
                    }
                }

                if has_closing_fence {
                    line_kinds[last_line] = LineKind::CodeFence;
                    let close_content = line_ranges[last_line].content.clone();
                    if !close_content.is_empty() {
                        doc_spans.push((
                            close_content,
                            StyleFlags::CODE_BLOCK | StyleFlags::SYNTAX_MARKER,
                        ));
                    }
                }

                let language = info
                    .split_whitespace()
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                code_blocks.push(CodeBlockSpan {
                    line_range: start_line..end_line,
                    has_opening_fence: true,
                    has_closing_fence,
                    language,
                });
            }
        }
        CodeBlockKind::Indented => {
            for line_idx in start_line..end_line {
                line_kinds[line_idx] = LineKind::CodeBlockBody;
                let c = line_ranges[line_idx].content.clone();
                if !c.is_empty() {
                    doc_spans.push((c, StyleFlags::CODE_BLOCK));
                }
            }
            if start_line < end_line {
                code_blocks.push(CodeBlockSpan {
                    line_range: start_line..end_line,
                    has_opening_fence: false,
                    has_closing_fence: false,
                    language: None,
                });
            }
        }
    }
}

fn is_closing_code_fence(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = skip_blockquote_prefix_bytes(bytes);
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    if i >= bytes.len() || (bytes[i] != b'`' && bytes[i] != b'~') {
        return false;
    }
    let ch = bytes[i];
    let fence_start = i;
    while i < bytes.len() && bytes[i] == ch {
        i += 1;
    }
    let fence_len = i - fence_start;
    fence_len >= 3 && bytes[i..].iter().all(|&b| b == b' ' || b == b'\t')
}

fn skip_blockquote_prefix_bytes(bytes: &[u8]) -> usize {
    let mut i = 0;
    loop {
        let saved = i;
        let mut spaces = 0;
        while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
            i += 1;
            spaces += 1;
        }
        if i < bytes.len() && bytes[i] == b'>' {
            i += 1;
            if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
        } else {
            return saved;
        }
    }
}

fn mark_blockquote_markers(
    text: &str,
    content: &Range<usize>,
    max_depth: u8,
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) -> usize {
    let bytes = text[content.clone()].as_bytes();
    let mut i = 0;
    let mut found = 0u8;
    while found < max_depth {
        let saved = i;
        let mut spaces = 0;
        while i < bytes.len() && bytes[i] == b' ' && spaces < 3 {
            i += 1;
            spaces += 1;
        }
        if i < bytes.len() && bytes[i] == b'>' {
            doc_spans.push((
                (content.start + i)..(content.start + i + 1),
                StyleFlags::SYNTAX_MARKER,
            ));
            i += 1;
            if i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            found += 1;
        } else {
            i = saved;
            break;
        }
    }
    content.start + i
}

fn find_list_marker_on_line(text: &str, content: &Range<usize>) -> Option<Range<usize>> {
    let bytes = text[content.clone()].as_bytes();
    let mut i = skip_blockquote_prefix_bytes(bytes);
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    // Unordered list marker: `-`, `*`, or `+` followed by whitespace or EOL.
    if matches!(bytes[i], b'-' | b'*' | b'+')
        && (i + 1 == bytes.len() || bytes[i + 1] == b' ' || bytes[i + 1] == b'\t')
    {
        return Some((content.start + i)..(content.start + i + 1));
    }
    // Ordered list marker: 1..=9 ASCII digits followed by `.` or `)` and whitespace/EOL.
    let digit_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() && i - digit_start < 9 {
        i += 1;
    }
    if i > digit_start
        && i < bytes.len()
        && matches!(bytes[i], b'.' | b')')
        && (i + 1 == bytes.len() || bytes[i + 1] == b' ' || bytes[i + 1] == b'\t')
    {
        return Some((content.start + digit_start)..(content.start + i + 1));
    }
    None
}

/// Locate a Markdown task list checkbox (`[ ]`, `[x]`, or `[X]`) on a single logical line
/// (excluding trailing `\r`/`\n`), supporting unordered (`-`, `*`, `+`) and ordered (`1.`, `1)`)
/// list markers, leading indentation, and blockquote `>` prefixes.
///
/// Returns `(bracket_range, checked)` where `bracket_range` is the 3-byte line-local range
/// covering `[` through `]`. Requires whitespace or end-of-line after `]` so inline links like
/// `- [x](https://example.com)` are not matched.
pub fn find_task_checkbox_in_line(line: &str) -> Option<(Range<usize>, bool)> {
    let bytes = line.as_bytes();
    let mut i = skip_blockquote_prefix_bytes(bytes);
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }

    // List marker followed by at least one space/tab.
    if matches!(bytes[i], b'-' | b'*' | b'+') {
        i += 1;
    } else {
        let digit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() && i - digit_start < 9 {
            i += 1;
        }
        if i == digit_start || i >= bytes.len() || !matches!(bytes[i], b'.' | b')') {
            return None;
        }
        i += 1;
    }

    let ws_start = i;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i == ws_start || i + 3 > bytes.len() {
        return None;
    }

    if bytes[i] == b'['
        && matches!(bytes[i + 1], b' ' | b'x' | b'X')
        && bytes[i + 2] == b']'
        && (i + 3 == bytes.len() || matches!(bytes[i + 3], b' ' | b'\t'))
    {
        let checked = bytes[i + 1] != b' ';
        Some((i..(i + 3), checked))
    } else {
        None
    }
}

fn count_matching_edges(text: &str, range: &Range<usize>, ch: u8) -> usize {
    if range.end > text.len() || range.is_empty() {
        return 0;
    }
    let bytes = text[range.clone()].as_bytes();
    let leading = bytes.iter().take_while(|&&b| b == ch).count();
    let trailing = bytes.iter().rev().take_while(|&&b| b == ch).count();
    leading.min(trailing)
}

fn add_delimited_inline_span(
    text: &str,
    range: Range<usize>,
    delim_len: usize,
    content_flag: StyleFlags,
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    if range.end > text.len() || range.len() < delim_len * 2 {
        if !range.is_empty() {
            doc_spans.push((range, content_flag));
        }
        return;
    }
    let open_end = range.start + delim_len;
    let close_start = range.end - delim_len;
    if text.is_char_boundary(open_end) && text.is_char_boundary(close_start) {
        doc_spans.push((range.start..open_end, StyleFlags::SYNTAX_MARKER));
        if open_end < close_start {
            doc_spans.push((open_end..close_start, content_flag));
        }
        doc_spans.push((close_start..range.end, StyleFlags::SYNTAX_MARKER));
    } else {
        doc_spans.push((range, content_flag));
    }
}

#[allow(clippy::too_many_arguments)]
fn process_link_or_image(
    text: &str,
    line_ranges: &[LineRange],
    range: Range<usize>,
    link_type: LinkType,
    dest_url: &str,
    is_image: bool,
    max_child_end: usize,
    blockquote_depths: &[u8],
    line_kinds: &mut [LineKind],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
    links: &mut Vec<LineLink>,
    images: &mut Vec<LineImage>,
) {
    if range.end > text.len() || range.is_empty() {
        return;
    }
    let slice = &text[range.clone()];
    let mut visible_doc_range: Option<Range<usize>> = None;
    let label_flag = if is_image {
        StyleFlags::IMAGE_ALT
    } else {
        StyleFlags::LINK_TEXT
    };
    let link_kind = if matches!(link_type, LinkType::WikiLink { .. }) {
        LinkKind::WikiLink
    } else {
        LinkKind::Url
    };
    let resolved_url = if matches!(link_type, LinkType::Email)
        && !dest_url.is_empty()
        && !dest_url.starts_with("mailto:")
    {
        format!("mailto:{dest_url}")
    } else {
        dest_url.to_string()
    };

    match link_type {
        LinkType::Autolink | LinkType::Email => {
            if slice.starts_with('<') && slice.ends_with('>') && range.len() >= 2 {
                doc_spans.push((range.start..range.start + 1, StyleFlags::SYNTAX_MARKER));
                doc_spans.push((
                    range.start + 1..range.end - 1,
                    StyleFlags::LINK_URL | StyleFlags::AUTOLINK,
                ));
                doc_spans.push((range.end - 1..range.end, StyleFlags::SYNTAX_MARKER));
                visible_doc_range = Some((range.start + 1)..(range.end - 1));
            } else {
                doc_spans.push((range.clone(), StyleFlags::LINK_URL | StyleFlags::AUTOLINK));
                visible_doc_range = Some(range.clone());
            }
        }
        LinkType::Inline => {
            let open_len = if is_image && slice.starts_with("![") {
                2
            } else if slice.starts_with('[') {
                1
            } else {
                0
            };
            if open_len == 0 {
                doc_spans.push((range.clone(), label_flag));
                visible_doc_range = Some(range.clone());
            } else {
                let text_start = range.start + open_len;
                doc_spans.push((range.start..text_start, StyleFlags::SYNTAX_MARKER));

                let search_from = max_child_end.clamp(text_start, range.end);
                let close_bracket = text[search_from..range.end]
                    .find("](")
                    .map(|rel| search_from + rel)
                    .or_else(|| {
                        text[text_start..range.end]
                            .rfind("](")
                            .map(|rel| text_start + rel)
                    });

                if let Some(cb) = close_bracket {
                    if text_start < cb {
                        doc_spans.push((text_start..cb, label_flag));
                        visible_doc_range = Some(text_start..cb);
                    }
                    // `](`
                    let url_start = (cb + 2).min(range.end);
                    doc_spans.push((cb..url_start, StyleFlags::SYNTAX_MARKER));
                    if slice.ends_with(')') && range.end > url_start {
                        let url_end = range.end - 1;
                        if url_start < url_end {
                            doc_spans.push((url_start..url_end, StyleFlags::LINK_URL));
                        }
                        doc_spans.push((url_end..range.end, StyleFlags::SYNTAX_MARKER));
                    } else if url_start < range.end {
                        doc_spans.push((url_start..range.end, StyleFlags::LINK_URL));
                    }
                } else if text_start < range.end {
                    doc_spans.push((text_start..range.end, label_flag));
                    visible_doc_range = Some(text_start..range.end);
                }
            }
        }
        LinkType::Reference
        | LinkType::ReferenceUnknown
        | LinkType::Collapsed
        | LinkType::CollapsedUnknown
        | LinkType::Shortcut
        | LinkType::ShortcutUnknown => {
            let open_len = if is_image && slice.starts_with("![") {
                2
            } else if slice.starts_with('[') {
                1
            } else {
                0
            };
            if open_len == 0 {
                doc_spans.push((range.clone(), label_flag));
                visible_doc_range = Some(range.clone());
            } else {
                let text_start = range.start + open_len;
                doc_spans.push((range.start..text_start, StyleFlags::SYNTAX_MARKER));
                let search_from = max_child_end.clamp(text_start, range.end);
                if let Some(rel) = text[search_from..range.end].find(']') {
                    let cb = search_from + rel;
                    if text_start < cb {
                        doc_spans.push((text_start..cb, label_flag));
                        visible_doc_range = Some(text_start..cb);
                    }
                    doc_spans.push((cb..cb + 1, StyleFlags::SYNTAX_MARKER));
                    if cb + 1 < range.end {
                        let rest_start = cb + 1;
                        if text.as_bytes()[rest_start] == b'[' && slice.ends_with(']') {
                            doc_spans.push((rest_start..rest_start + 1, StyleFlags::SYNTAX_MARKER));
                            if rest_start + 1 < range.end - 1 {
                                doc_spans
                                    .push((rest_start + 1..range.end - 1, StyleFlags::LINK_URL));
                            }
                            doc_spans.push((range.end - 1..range.end, StyleFlags::SYNTAX_MARKER));
                        } else {
                            doc_spans.push((rest_start..range.end, StyleFlags::LINK_URL));
                        }
                    }
                } else if text_start < range.end {
                    doc_spans.push((text_start..range.end, label_flag));
                    visible_doc_range = Some(text_start..range.end);
                }
            }
        }
        LinkType::WikiLink { .. } => {
            let open_len = if is_image && slice.starts_with("![[") {
                3
            } else if slice.starts_with("[[") {
                2
            } else {
                0
            };
            let close_len = if slice.ends_with("]]") { 2 } else { 0 };
            if open_len > 0 && close_len > 0 && range.len() >= open_len + close_len {
                let inner_start = range.start + open_len;
                let inner_end = range.end - close_len;
                doc_spans.push((range.start..inner_start, StyleFlags::SYNTAX_MARKER));
                let inner = &text[inner_start..inner_end];
                if let Some(pipe_rel) = inner.find('|') {
                    let pipe_pos = inner_start + pipe_rel;
                    if inner_start < pipe_pos {
                        doc_spans.push((inner_start..pipe_pos, StyleFlags::LINK_URL));
                    }
                    doc_spans.push((pipe_pos..pipe_pos + 1, StyleFlags::SYNTAX_MARKER));
                    if pipe_pos + 1 < inner_end {
                        doc_spans
                            .push(((pipe_pos + 1)..inner_end, StyleFlags::WIKILINK | label_flag));
                        visible_doc_range = Some((pipe_pos + 1)..inner_end);
                    }
                } else if inner_start < inner_end {
                    doc_spans.push((inner_start..inner_end, StyleFlags::WIKILINK | label_flag));
                    visible_doc_range = Some(inner_start..inner_end);
                }
                doc_spans.push((inner_end..range.end, StyleFlags::SYNTAX_MARKER));
            } else {
                doc_spans.push((range.clone(), StyleFlags::WIKILINK | label_flag));
                visible_doc_range = Some(range.clone());
            }
        }
    }

    if is_image {
        let line_idx = byte_to_line_idx(line_ranges, range.start);
        if let Some(lr) = line_ranges.get(line_idx) {
            let content = &lr.content;
            if range.start >= content.start && range.end <= content.end {
                let alt = visible_doc_range
                    .as_ref()
                    .and_then(|r| text.get(r.clone()))
                    .unwrap_or("")
                    .to_string();
                let before_empty = text[content.start..range.start].trim().is_empty();
                let after_empty = text[range.end..content.end].trim().is_empty();
                let is_standalone = before_empty
                    && after_empty
                    && line_kinds[line_idx] == LineKind::Normal
                    && blockquote_depths[line_idx] == 0;
                if is_standalone {
                    line_kinds[line_idx] = LineKind::StandaloneImage;
                }
                images.push(LineImage {
                    line_idx,
                    alt,
                    url: resolved_url,
                    full_range: (range.start - content.start)..(range.end - content.start),
                    is_standalone,
                });
            }
        }
        return;
    }

    if !resolved_url.is_empty()
        && let Some(vis) = visible_doc_range
        && !vis.is_empty()
    {
        let (start_line, end_line) = range_to_line_span(line_ranges, vis.clone());
        for (line_idx, lr) in line_ranges
            .iter()
            .enumerate()
            .take(end_line)
            .skip(start_line)
        {
            let content = &lr.content;
            let seg_start = vis.start.max(content.start);
            let seg_end = vis.end.min(content.end);
            if seg_start < seg_end {
                let full_start = range.start.max(content.start) - content.start;
                let full_end = range.end.min(content.end).saturating_sub(content.start);
                links.push(LineLink {
                    line_idx,
                    text_range: (seg_start - content.start)..(seg_end - content.start),
                    full_range: full_start..full_end.max(seg_end - content.start),
                    url: resolved_url.clone(),
                    kind: link_kind,
                });
            }
        }
    }
}

/// Detect GFM Alert (`> [!NOTE]`) or Obsidian-style callout (`> [!tip] Custom Title`)
/// on the first line of a blockquote.
fn parse_callout_header(
    line: &str,
    gfm_kind: Option<BlockQuoteKind>,
) -> Option<(CalloutKind, String, Range<usize>)> {
    let bytes = line.as_bytes();
    let mut i = skip_blockquote_prefix_bytes(bytes);
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i + 3 >= bytes.len() || bytes[i] != b'[' || bytes[i + 1] != b'!' {
        return None;
    }
    let tag_start = i;
    let rel_close = line[i + 2..].find(']')?;
    let tag_inner = &line[i + 2..i + 2 + rel_close];
    let tag_end = i + 2 + rel_close + 1;

    let kind = gfm_kind
        .map(CalloutKind::from_gfm)
        .or_else(|| CalloutKind::from_tag(tag_inner))?;

    let rest = line[tag_end..].trim();
    // Optional Obsidian foldable `+` / `-` marker right after `]`.
    let custom_title = rest
        .strip_prefix('+')
        .or_else(|| rest.strip_prefix('-'))
        .map(str::trim)
        .unwrap_or(rest);
    let title = if custom_title.is_empty() {
        kind.default_title().to_string()
    } else {
        custom_title.to_string()
    };

    Some((kind, title, tag_start..tag_end))
}

fn process_display_math(
    text: &str,
    line_ranges: &[LineRange],
    doc_range: Range<usize>,
    line_kinds: &mut [LineKind],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
    math_blocks: &mut Vec<MathBlockSpan>,
) {
    let (start_line, end_line) = range_to_line_span(line_ranges, doc_range.clone());
    if start_line >= end_line {
        return;
    }

    if start_line + 1 == end_line {
        // Single-line `$$expr$$` display math.
        let line_idx = start_line;
        let delim_len = count_matching_edges(text, &doc_range, b'$').min(2);
        if delim_len > 0 && doc_range.len() >= delim_len * 2 {
            let open_end = doc_range.start + delim_len;
            let close_start = doc_range.end - delim_len;
            doc_spans.push((
                doc_range.start..open_end,
                StyleFlags::DISPLAY_MATH | StyleFlags::SYNTAX_MARKER,
            ));
            if open_end < close_start {
                doc_spans.push((open_end..close_start, StyleFlags::DISPLAY_MATH));
            }
            doc_spans.push((
                close_start..doc_range.end,
                StyleFlags::DISPLAY_MATH | StyleFlags::SYNTAX_MARKER,
            ));
        } else if !doc_range.is_empty() {
            doc_spans.push((doc_range, StyleFlags::DISPLAY_MATH));
        }
        let content = &line_ranges[line_idx].content;
        if text[content.clone()].trim().starts_with("$$") {
            line_kinds[line_idx] = LineKind::MathBlockBody;
            math_blocks.push(MathBlockSpan {
                line_range: start_line..end_line,
                has_open_delim: false,
                has_close_delim: false,
            });
        }
        return;
    }

    // Multi-line `$$ ... $$` block.
    let first_str = text[line_ranges[start_line].content.clone()].trim();
    let last_line = end_line - 1;
    let last_str = text[line_ranges[last_line].content.clone()].trim();
    let has_open_delim = first_str == "$$";
    let has_close_delim = last_line > start_line && last_str == "$$";

    if has_open_delim {
        line_kinds[start_line] = LineKind::MathFence;
        let c = line_ranges[start_line].content.clone();
        if !c.is_empty() {
            doc_spans.push((c, StyleFlags::DISPLAY_MATH | StyleFlags::SYNTAX_MARKER));
        }
    }
    let body_start = if has_open_delim {
        start_line + 1
    } else {
        start_line
    };
    let body_end = if has_close_delim { last_line } else { end_line };
    for line_idx in body_start..body_end {
        line_kinds[line_idx] = LineKind::MathBlockBody;
        let c = line_ranges[line_idx].content.clone();
        if !c.is_empty() {
            doc_spans.push((c, StyleFlags::DISPLAY_MATH));
        }
    }
    if has_close_delim {
        line_kinds[last_line] = LineKind::MathFence;
        let c = line_ranges[last_line].content.clone();
        if !c.is_empty() {
            doc_spans.push((c, StyleFlags::DISPLAY_MATH | StyleFlags::SYNTAX_MARKER));
        }
    }

    math_blocks.push(MathBlockSpan {
        line_range: start_line..end_line,
        has_open_delim,
        has_close_delim,
    });
}

fn process_footnote_reference(
    text: &str,
    line_ranges: &[LineRange],
    doc_range: Range<usize>,
    label: &str,
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
    links: &mut Vec<LineLink>,
) {
    if doc_range.end > text.len() || doc_range.len() < 4 {
        return;
    }
    let slice = &text[doc_range.clone()];
    if slice.starts_with("[^") && slice.ends_with(']') {
        let inner_start = doc_range.start + 2;
        let inner_end = doc_range.end - 1;
        doc_spans.push((doc_range.start..inner_start, StyleFlags::SYNTAX_MARKER));
        if inner_start < inner_end {
            doc_spans.push((inner_start..inner_end, StyleFlags::FOOTNOTE_REF));
        }
        doc_spans.push((inner_end..doc_range.end, StyleFlags::SYNTAX_MARKER));

        let line_idx = byte_to_line_idx(line_ranges, doc_range.start);
        if let Some(lr) = line_ranges.get(line_idx)
            && inner_start >= lr.content.start
            && inner_end <= lr.content.end
        {
            links.push(LineLink {
                line_idx,
                text_range: (inner_start - lr.content.start)..(inner_end - lr.content.start),
                full_range: (doc_range.start - lr.content.start)
                    ..(doc_range.end - lr.content.start),
                url: label.to_string(),
                kind: LinkKind::Footnote,
            });
        }
    }
}

fn process_footnote_definition(
    text: &str,
    line_ranges: &[LineRange],
    doc_range: Range<usize>,
    label: &str,
    line_kinds: &mut [LineKind],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
    footnote_defs: &mut Vec<FootnoteDefSpan>,
) {
    let start_line = byte_to_line_idx(line_ranges, doc_range.start);
    if start_line >= line_ranges.len() {
        return;
    }
    line_kinds[start_line] = LineKind::FootnoteDefinition;
    let content = &line_ranges[start_line].content;
    let line_str = &text[content.clone()];
    if let Some(open_rel) = line_str.find("[^")
        && let Some(close_rel) = line_str[open_rel + 2..].find("]:")
    {
        let open_doc = content.start + open_rel;
        let label_start = open_doc + 2;
        let label_end = label_start + close_rel;
        let colon_end = (label_end + 2).min(content.end);
        doc_spans.push((open_doc..label_start, StyleFlags::SYNTAX_MARKER));
        if label_start < label_end {
            doc_spans.push((label_start..label_end, StyleFlags::FOOTNOTE_REF));
        }
        doc_spans.push((label_end..colon_end, StyleFlags::SYNTAX_MARKER));
    }
    footnote_defs.push(FootnoteDefSpan {
        label: label.to_string(),
        line_idx: start_line,
        byte_offset: content.start,
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HtmlInlineTag {
    Kbd,
    Mark,
    Underline,
    Strike,
    Sup,
    Sub,
}

impl HtmlInlineTag {
    fn style_flag(self) -> StyleFlags {
        match self {
            Self::Kbd => StyleFlags::KBD,
            Self::Mark => StyleFlags::HIGHLIGHT,
            Self::Underline => StyleFlags::UNDERLINE,
            Self::Strike => StyleFlags::STRIKETHROUGH,
            Self::Sup => StyleFlags::SUPERSCRIPT,
            Self::Sub => StyleFlags::SUBSCRIPT,
        }
    }
}

fn classify_html_tag(raw: &str) -> Option<(HtmlInlineTag, bool)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return None;
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    let (is_close, name_part) = if let Some(rest) = inner.strip_prefix('/') {
        (true, rest.trim())
    } else {
        (false, inner)
    };
    let name = name_part
        .split(|c: char| c.is_whitespace() || c == '/')
        .next()?
        .to_ascii_lowercase();
    let tag = match name.as_str() {
        "kbd" => HtmlInlineTag::Kbd,
        "mark" => HtmlInlineTag::Mark,
        "u" | "ins" => HtmlInlineTag::Underline,
        "del" | "s" => HtmlInlineTag::Strike,
        "sup" => HtmlInlineTag::Sup,
        "sub" => HtmlInlineTag::Sub,
        _ => return None,
    };
    Some((tag, is_close))
}

fn process_html_event(
    text: &str,
    doc_range: Range<usize>,
    html: &str,
    tag_stack: &mut Vec<(HtmlInlineTag, usize)>,
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    if doc_range.end > text.len() || doc_range.is_empty() {
        return;
    }
    let trimmed = html.trim();
    if trimmed.starts_with("<!--") {
        doc_spans.push((
            doc_range,
            StyleFlags::HTML_COMMENT | StyleFlags::SYNTAX_MARKER,
        ));
        return;
    }
    if let Some((tag, is_close)) = classify_html_tag(html) {
        doc_spans.push((doc_range.clone(), StyleFlags::SYNTAX_MARKER));
        if is_close {
            if let Some(pos) = tag_stack.iter().rposition(|(t, _)| *t == tag) {
                let (_, content_start) = tag_stack.remove(pos);
                if content_start < doc_range.start {
                    doc_spans.push((content_start..doc_range.start, tag.style_flag()));
                }
            }
        } else {
            tag_stack.push((tag, doc_range.end));
        }
    }
}

fn is_in_excluded(excluded: &[Range<usize>], byte_pos: usize) -> bool {
    let idx = excluded.partition_point(|r| r.end <= byte_pos);
    excluded
        .get(idx)
        .is_some_and(|r| byte_pos >= r.start && byte_pos < r.end)
}

/// Scan non-code, non-frontmatter lines for CommonMark link reference definitions:
/// `[label]: https://example.com "Optional Title"`
fn scan_reference_link_defs(
    text: &str,
    line_ranges: &[LineRange],
    line_kinds: &mut [LineKind],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
    links: &mut Vec<LineLink>,
) {
    for (line_idx, lr) in line_ranges.iter().enumerate() {
        if line_kinds[line_idx] != LineKind::Normal {
            continue;
        }
        let content = &lr.content;
        if content.is_empty() {
            continue;
        }
        let line = &text[content.clone()];
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() && bytes[i] == b' ' && i < 3 {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'[' || (i + 1 < bytes.len() && bytes[i + 1] == b'^') {
            continue;
        }
        let Some(rel_close) = line[i + 1..].find("]:") else {
            continue;
        };
        let label_start = i + 1;
        let label_end = label_start + rel_close;
        if label_start == label_end || line[label_start..label_end].contains('[') {
            continue;
        }
        let mut url_start = label_end + 2;
        while url_start < bytes.len() && (bytes[url_start] == b' ' || bytes[url_start] == b'\t') {
            url_start += 1;
        }
        if url_start >= bytes.len() {
            continue;
        }
        let mut url_end = url_start;
        while url_end < bytes.len() && !bytes[url_end].is_ascii_whitespace() {
            url_end += 1;
        }
        let raw_url = &line[url_start..url_end];
        let clean_url = raw_url
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw_url);
        if clean_url.is_empty() {
            continue;
        }

        line_kinds[line_idx] = LineKind::LinkReferenceDef;
        doc_spans.push((
            (content.start + i)..(content.start + label_start),
            StyleFlags::SYNTAX_MARKER,
        ));
        doc_spans.push((
            (content.start + label_start)..(content.start + label_end),
            StyleFlags::LINK_TEXT,
        ));
        doc_spans.push((
            (content.start + label_end)..(content.start + label_end + 2),
            StyleFlags::SYNTAX_MARKER,
        ));
        doc_spans.push((
            (content.start + url_start)..(content.start + url_end),
            StyleFlags::LINK_URL,
        ));
        if url_end < bytes.len() {
            let rest = &line[url_end..];
            let trimmed_offset = rest.len() - rest.trim_start().len();
            let title_start = url_end + trimmed_offset;
            if title_start < bytes.len() {
                doc_spans.push((
                    (content.start + title_start)..content.end,
                    StyleFlags::ITALIC | StyleFlags::SYNTAX_MARKER,
                ));
            }
        }
        if is_safe_open_url(clean_url) {
            links.push(LineLink {
                line_idx,
                text_range: url_start..url_end,
                full_range: i..url_end,
                url: clean_url.to_string(),
                kind: LinkKind::Url,
            });
        }
    }
}

/// Scan for extended Markdown `==highlight==` spans outside code/math/frontmatter.
fn scan_highlights(
    text: &str,
    line_ranges: &[LineRange],
    line_kinds: &[LineKind],
    excluded: &[Range<usize>],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    for (line_idx, lr) in line_ranges.iter().enumerate() {
        let kind = line_kinds[line_idx];
        if kind.is_frontmatter() || kind.is_code_block() || kind.is_math_block() {
            continue;
        }
        let content = &lr.content;
        if content.len() < 5 {
            continue;
        }
        let bytes = text[content.clone()].as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        while i + 4 < len {
            if bytes[i] == b'='
                && bytes[i + 1] == b'='
                && (i == 0 || bytes[i - 1] != b'\\')
                && bytes[i + 2] != b'='
                && !bytes[i + 2].is_ascii_whitespace()
                && !is_in_excluded(excluded, content.start + i)
            {
                let mut j = i + 2;
                let mut found = None;
                while j + 1 < len {
                    if bytes[j] == b'='
                        && bytes[j + 1] == b'='
                        && bytes[j - 1] != b'\\'
                        && !bytes[j - 1].is_ascii_whitespace()
                        && !is_in_excluded(excluded, content.start + j)
                    {
                        found = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(close) = found {
                    let open_doc = content.start + i;
                    let close_doc = content.start + close;
                    doc_spans.push((open_doc..(open_doc + 2), StyleFlags::SYNTAX_MARKER));
                    doc_spans.push(((open_doc + 2)..close_doc, StyleFlags::HIGHLIGHT));
                    doc_spans.push((close_doc..(close_doc + 2), StyleFlags::SYNTAX_MARKER));
                    i = close + 2;
                    continue;
                }
            }
            i += 1;
        }
    }
}

/// Scan for extended Markdown `^sup^` and `~sub~` spans (single delimiter, non-whitespace
/// content, excluding `~~strikethrough~~`, `[^footnote]`, code, math, and frontmatter).
fn scan_super_subscripts(
    text: &str,
    line_ranges: &[LineRange],
    line_kinds: &[LineKind],
    excluded: &[Range<usize>],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    for (line_idx, lr) in line_ranges.iter().enumerate() {
        let kind = line_kinds[line_idx];
        if kind.is_frontmatter() || kind.is_code_block() || kind.is_math_block() {
            continue;
        }
        let content = &lr.content;
        if content.len() < 3 {
            continue;
        }
        let bytes = text[content.clone()].as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        while i + 2 < len {
            let b = bytes[i];
            if (b == b'^' || b == b'~')
                && (i == 0 || (bytes[i - 1] != b'\\' && bytes[i - 1] != b))
                && bytes[i + 1] != b
                && !(b == b'^' && i > 0 && bytes[i - 1] == b'[')
                && !bytes[i + 1].is_ascii_whitespace()
                && !is_in_excluded(excluded, content.start + i)
            {
                let mut j = i + 1;
                let mut found = None;
                while j < len {
                    if bytes[j].is_ascii_whitespace() {
                        break;
                    }
                    if bytes[j] == b
                        && bytes[j - 1] != b'\\'
                        && (j + 1 >= len || bytes[j + 1] != b)
                        && !is_in_excluded(excluded, content.start + j)
                    {
                        found = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(close) = found
                    && close > i + 1
                {
                    let flag = if b == b'^' {
                        StyleFlags::SUPERSCRIPT
                    } else {
                        StyleFlags::SUBSCRIPT
                    };
                    let open_doc = content.start + i;
                    let close_doc = content.start + close;
                    doc_spans.push((open_doc..(open_doc + 1), StyleFlags::SYNTAX_MARKER));
                    doc_spans.push(((open_doc + 1)..close_doc, flag));
                    doc_spans.push((close_doc..(close_doc + 1), StyleFlags::SYNTAX_MARKER));
                    i = close + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
}

/// Scan for bare GFM autolink URLs (`https://...`, `http://...`) not already inside links/code.
fn scan_bare_urls(
    text: &str,
    line_ranges: &[LineRange],
    line_kinds: &[LineKind],
    excluded: &[Range<usize>],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
    links: &mut Vec<LineLink>,
) {
    let mut new_links: Vec<LineLink> = Vec::new();
    for (line_idx, lr) in line_ranges.iter().enumerate() {
        let kind = line_kinds[line_idx];
        if kind.is_frontmatter()
            || kind.is_code_block()
            || kind.is_math_block()
            || kind == LineKind::LinkReferenceDef
        {
            continue;
        }
        let content = &lr.content;
        let line = &text[content.clone()];
        if !line.contains("http://") && !line.contains("https://") {
            continue;
        }
        let mut search_from = 0usize;
        while search_from < line.len() {
            let next_https = line[search_from..]
                .find("https://")
                .map(|p| search_from + p);
            let next_http = line[search_from..].find("http://").map(|p| search_from + p);
            let Some(start) = (match (next_https, next_http) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }) else {
                break;
            };

            let mut end = start;
            let bytes = line.as_bytes();
            while end < bytes.len()
                && !bytes[end].is_ascii_whitespace()
                && !matches!(bytes[end], b'<' | b'>' | b'"' | b'\'' | b'`')
            {
                end += 1;
            }
            // Strip trailing sentence punctuation per GFM autolink literal rules.
            while end > start
                && matches!(
                    bytes[end - 1],
                    b'.' | b',' | b';' | b':' | b'!' | b'?' | b')' | b']'
                )
            {
                if bytes[end - 1] == b')' {
                    let opens = line[start..end].bytes().filter(|&b| b == b'(').count();
                    let closes = line[start..end].bytes().filter(|&b| b == b')').count();
                    if closes <= opens {
                        break;
                    }
                }
                end -= 1;
            }

            let doc_start = content.start + start;
            let doc_end = content.start + end;
            let preceded_by_link_syntax = start > 0 && matches!(bytes[start - 1], b'(' | b'<');
            let already_linked = links.iter().any(|l| {
                l.line_idx == line_idx && l.full_range.start <= start && l.full_range.end >= end
            });

            if end > start + 8
                && !preceded_by_link_syntax
                && !already_linked
                && !is_in_excluded(excluded, doc_start)
            {
                doc_spans.push((
                    doc_start..doc_end,
                    StyleFlags::LINK_URL | StyleFlags::AUTOLINK,
                ));
                new_links.push(LineLink {
                    line_idx,
                    text_range: start..end,
                    full_range: start..end,
                    url: line[start..end].to_string(),
                    kind: LinkKind::Url,
                });
            }

            search_from = end.max(start + 1);
        }
    }
    links.extend(new_links);
}

/// Mark CommonMark backslash escapes (`\*`, `\_`, `\[`, `\\`, etc.) as `SYNTAX_MARKER`
/// so they are dimmed in Raw mode and cleanly hidden in Rendered mode.
fn scan_backslash_escapes(
    text: &str,
    line_ranges: &[LineRange],
    line_kinds: &[LineKind],
    excluded: &[Range<usize>],
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    for (line_idx, lr) in line_ranges.iter().enumerate() {
        let kind = line_kinds[line_idx];
        if kind.is_frontmatter() || kind.is_code_block() || kind.is_math_block() {
            continue;
        }
        let content = &lr.content;
        let bytes = text[content.clone()].as_bytes();
        let mut i = 0usize;
        while i + 1 < bytes.len() {
            if bytes[i] == b'\\' && bytes[i + 1].is_ascii_punctuation() {
                let doc_pos = content.start + i;
                if !is_in_excluded(excluded, doc_pos) {
                    doc_spans.push((doc_pos..(doc_pos + 1), StyleFlags::SYNTAX_MARKER));
                }
                i += 2;
                continue;
            }
            i += 1;
        }
    }
}

fn mark_table_pipes(
    text: &str,
    content: &Range<usize>,
    is_header: bool,
    doc_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    if content.is_empty() {
        return;
    }
    let bytes = text[content.clone()].as_bytes();
    let mut cell_start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'|' && (i == 0 || bytes[i - 1] != b'\\') {
            if is_header && cell_start < i {
                doc_spans.push((
                    (content.start + cell_start)..(content.start + i),
                    StyleFlags::BOLD,
                ));
            }
            doc_spans.push((
                (content.start + i)..(content.start + i + 1),
                StyleFlags::TABLE_BORDER | StyleFlags::SYNTAX_MARKER,
            ));
            cell_start = i + 1;
        }
    }
    if is_header && cell_start < bytes.len() {
        doc_spans.push(((content.start + cell_start)..content.end, StyleFlags::BOLD));
    }
}

/// Flatten document-level overlapping spans into per-line contiguous, non-overlapping runs
/// in a single O(L + S log S) pass.
fn flatten_spans_by_line(
    line_ranges: &[LineRange],
    line_kinds: &[LineKind],
    blockquote_depths: &[u8],
    doc_spans: &mut [(Range<usize>, StyleFlags)],
) -> (Vec<LineMeta>, Vec<StyledRun>) {
    doc_spans.sort_unstable_by_key(|(r, _)| (r.start, r.end));

    let mut lines = Vec::with_capacity(line_ranges.len());
    let mut runs: Vec<StyledRun> = Vec::with_capacity(line_ranges.len() * 2);

    // Active spans whose `range.end > current_line_start`.
    let mut active: Vec<(Range<usize>, StyleFlags)> = Vec::new();
    let mut span_cursor = 0usize;
    let mut breakpoints: Vec<usize> = Vec::with_capacity(32);

    for (line_idx, lr) in line_ranges.iter().enumerate() {
        let line_start = lr.content.start;
        let line_end = lr.content.end;
        let line_len = line_end - line_start;
        let kind = line_kinds[line_idx];
        let blockquote_depth = blockquote_depths[line_idx];

        // Drop spans that ended before this line starts.
        active.retain(|(r, _)| r.end > line_start);
        // Pull in any spans starting before this line ends.
        while span_cursor < doc_spans.len() && doc_spans[span_cursor].0.start < line_end {
            let (r, flags) = doc_spans[span_cursor].clone();
            span_cursor += 1;
            if r.end > line_start && r.start < r.end {
                active.push((r, flags));
            }
        }

        let runs_start = runs.len() as u32;

        if line_len > 0 {
            if active.is_empty() {
                runs.push(StyledRun {
                    start: 0,
                    end: line_len,
                    flags: StyleFlags::NONE,
                });
            } else {
                breakpoints.clear();
                breakpoints.push(0);
                breakpoints.push(line_len);
                for (r, _) in &active {
                    let s = r.start.saturating_sub(line_start).min(line_len);
                    let e = r.end.saturating_sub(line_start).min(line_len);
                    if s < e {
                        breakpoints.push(s);
                        breakpoints.push(e);
                    }
                }
                breakpoints.sort_unstable();
                breakpoints.dedup();

                for pair in breakpoints.windows(2) {
                    let seg_start = pair[0];
                    let seg_end = pair[1];
                    if seg_start >= seg_end {
                        continue;
                    }
                    let doc_seg_start = line_start + seg_start;
                    let doc_seg_end = line_start + seg_end;
                    let mut combined = StyleFlags::NONE;
                    for (r, flags) in &active {
                        if r.start <= doc_seg_start && r.end >= doc_seg_end {
                            combined |= *flags;
                        }
                    }
                    if (runs.len() as u32) > runs_start
                        && let Some(last) = runs.last_mut()
                        && last.flags == combined
                        && last.end == seg_start
                    {
                        last.end = seg_end;
                    } else {
                        runs.push(StyledRun {
                            start: seg_start,
                            end: seg_end,
                            flags: combined,
                        });
                    }
                }
            }
        }

        let runs_end = runs.len() as u32;
        let fingerprint = compute_line_fingerprint(
            kind,
            blockquote_depth,
            &runs[runs_start as usize..runs_end as usize],
        );

        lines.push(LineMeta {
            kind,
            blockquote_depth,
            runs_start,
            runs_end,
            fingerprint,
        });
    }

    (lines, runs)
}

fn compute_line_fingerprint(kind: LineKind, blockquote_depth: u8, runs: &[StyledRun]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    kind.hash(&mut hasher);
    blockquote_depth.hash(&mut hasher);
    runs.hash(&mut hasher);
    hasher.finish()
}

// ---------------------------------------------------------------------------
// Focus Dimming Range Resolution (Sentence & Paragraph)
// ---------------------------------------------------------------------------

/// Compute the active document byte range that remains at full brightness under
/// `mode`. Returns `None` when Focus Dimming is [`FocusDimmingMode::Off`].
pub fn active_focus_range(
    buffer: &TextBuffer,
    doc: &MarkdownDocument,
    mode: FocusDimmingMode,
) -> Option<Range<usize>> {
    match mode {
        FocusDimmingMode::Off => None,
        FocusDimmingMode::Paragraph => Some(active_paragraph_range(buffer, doc)),
        FocusDimmingMode::Sentence => Some(active_sentence_range(buffer, doc)),
    }
}

fn is_blank_line(buffer: &TextBuffer, line_idx: usize) -> bool {
    buffer
        .line_text(line_idx)
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

fn is_standalone_block_line(kind: LineKind) -> bool {
    matches!(
        kind,
        LineKind::AtxHeading { .. }
            | LineKind::SetextHeading { .. }
            | LineKind::SetextUnderline
            | LineKind::HorizontalRule
    )
}

fn active_paragraph_range(buffer: &TextBuffer, doc: &MarkdownDocument) -> Range<usize> {
    if buffer.is_empty() {
        return 0..0;
    }
    let sel = buffer.selection().range();
    let total_lines = buffer.len_lines();
    let start_line = buffer.byte_to_line(sel.start);
    let mut end_line = buffer.byte_to_line(sel.end);
    if sel.end > sel.start && end_line > start_line && sel.end == buffer.line_to_byte(end_line) {
        end_line -= 1;
    }

    let start_kind = doc.line_meta(start_line).kind;

    // Frontmatter block as a unit.
    if start_kind.is_frontmatter()
        && let Some(fm) = doc.frontmatter()
    {
        return fm.byte_range.clone();
    }

    // Fenced/indented code block as a unit when selection starts inside one.
    if start_kind.is_code_block() {
        let mut top = start_line;
        while top > 0 && doc.line_meta(top - 1).kind.is_code_block() {
            top -= 1;
            if doc.line_meta(top).kind == LineKind::CodeFence {
                break;
            }
        }
        let mut bottom = end_line;
        while bottom + 1 < total_lines && doc.line_meta(bottom + 1).kind.is_code_block() {
            bottom += 1;
            if doc.line_meta(bottom).kind == LineKind::CodeFence {
                break;
            }
        }
        return buffer.line_to_byte(top)..buffer.line_content_byte_range(bottom).end;
    }

    // Single blank line or standalone heading/HR when selection is collapsed on it.
    if start_line == end_line {
        if is_blank_line(buffer, start_line) {
            return buffer.line_byte_range(start_line);
        }
        if let LineKind::SetextHeading { .. } = start_kind {
            let mut bottom = start_line;
            while bottom + 1 < total_lines
                && matches!(
                    doc.line_meta(bottom + 1).kind,
                    LineKind::SetextHeading { .. } | LineKind::SetextUnderline
                )
            {
                bottom += 1;
            }
            return buffer.line_to_byte(start_line)..buffer.line_content_byte_range(bottom).end;
        }
        if is_standalone_block_line(start_kind) {
            return buffer.line_content_byte_range(start_line);
        }
    }

    // Expand upward and downward across contiguous non-blank prose lines.
    let can_join = |idx: usize| -> bool {
        if is_blank_line(buffer, idx) {
            return false;
        }
        let k = doc.line_meta(idx).kind;
        !is_standalone_block_line(k) && !k.is_code_block() && !k.is_frontmatter()
    };

    let mut top = start_line;
    while top > 0 && can_join(top - 1) {
        top -= 1;
    }
    let mut bottom = end_line;
    while bottom + 1 < total_lines && can_join(bottom + 1) {
        bottom += 1;
    }

    buffer.line_to_byte(top)..buffer.line_content_byte_range(bottom).end
}

fn active_sentence_range(buffer: &TextBuffer, doc: &MarkdownDocument) -> Range<usize> {
    let para_range = active_paragraph_range(buffer, doc);
    if para_range.is_empty() {
        return para_range;
    }

    let sel = buffer.selection().range();
    let cursor_line = buffer.byte_to_line(sel.start);
    let kind = doc.line_meta(cursor_line).kind;

    // Non-prose blocks (frontmatter, code blocks, horizontal rules) stay whole-block focused.
    if kind.is_frontmatter() || kind.is_code_block() || kind == LineKind::HorizontalRule {
        return para_range;
    }

    let para_text = buffer.slice_bytes(para_range.clone());
    if para_text.trim().is_empty() {
        return para_range;
    }

    let (sentences, last_terminated) = split_sentence_ranges_inner(&para_text);
    if sentences.is_empty() {
        return para_range;
    }

    let rel_start = sel
        .start
        .saturating_sub(para_range.start)
        .min(para_text.len());
    let rel_end = sel
        .end
        .saturating_sub(para_range.start)
        .min(para_text.len());

    // Selection spanning multiple sentences highlights from the first touched sentence
    // through the last touched sentence.
    if rel_end > rel_start {
        let first = sentences
            .iter()
            .find(|s| s.end > rel_start)
            .unwrap_or_else(|| sentences.last().unwrap());
        let last = sentences
            .iter()
            .rev()
            .find(|s| s.start < rel_end)
            .unwrap_or_else(|| sentences.first().unwrap());
        let s = first.start.min(last.start);
        let e = first.end.max(last.end);
        return (para_range.start + s)..(para_range.start + e);
    }

    // Collapsed cursor: find sentence containing cursor (inclusive of sentence end so
    // typing at the end of a sentence keeps it focused until whitespace begins a new one).
    for sent in &sentences {
        if rel_start >= sent.start && rel_start <= sent.end {
            return (para_range.start + sent.start)..(para_range.start + sent.end);
        }
    }

    // Cursor is in whitespace before the first sentence or between two sentences.
    if let Some(next_sent) = sentences.iter().find(|s| s.start > rel_start) {
        return (para_range.start + next_sent.start)..(para_range.start + next_sent.end);
    }

    // Cursor is in trailing whitespace after an unterminated sentence still being typed:
    // keep the sentence focused so typing spaces between words doesn't flash it off and on.
    if !last_terminated && let Some(last_sent) = sentences.last() {
        return (para_range.start + last_sent.start)..(para_range.start + last_sent.end);
    }

    // Cursor is in trailing whitespace after the final terminated sentence (ready to type a new sentence).
    (para_range.start + rel_start)..(para_range.start + rel_start)
}

/// Split a paragraph into sentence byte ranges (trimmed of leading/trailing inter-sentence whitespace).
pub fn split_sentence_ranges(paragraph: &str) -> Vec<Range<usize>> {
    split_sentence_ranges_inner(paragraph).0
}

fn split_sentence_ranges_inner(paragraph: &str) -> (Vec<Range<usize>>, bool) {
    let mut sentences = Vec::new();
    let mut last_terminated = false;
    let bytes = paragraph.as_bytes();
    let len = bytes.len();

    let mut sent_start = skip_ws(paragraph, 0);
    if sent_start >= len {
        return (sentences, false);
    }

    let mut idx = sent_start;
    while idx < len {
        let ch = paragraph[idx..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        if is_sentence_terminator(ch) {
            // Check for ordered-list marker like `1. ` at the start of a line.
            if ch == '.' && is_ordered_list_prefix(paragraph, idx) {
                idx += ch_len;
                continue;
            }
            // Check for common English abbreviations like `Dr.`, `e.g.`, `Mr.`.
            if ch == '.' && is_common_abbreviation(paragraph, idx) {
                idx += ch_len;
                continue;
            }

            // Consume consecutive terminal punctuation (`...`, `?!`, `!!`).
            let mut end = idx + ch_len;
            while end < len {
                let next_ch = paragraph[end..].chars().next().unwrap();
                if is_sentence_terminator(next_ch) {
                    end += next_ch.len_utf8();
                } else {
                    break;
                }
            }

            // Consume trailing closing quotes, brackets, or inline Markdown delimiters.
            while end < len {
                let next_ch = paragraph[end..].chars().next().unwrap();
                if is_closing_punctuation(next_ch) {
                    end += next_ch.len_utf8();
                } else {
                    break;
                }
            }

            // A terminator only ends a sentence if followed by whitespace or end-of-paragraph,
            // or if it's a CJK full-width terminator (`。`, `！`, `？`).
            let followed_by_boundary = end >= len
                || matches!(ch, '。' | '！' | '？')
                || paragraph[end..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace);

            if followed_by_boundary {
                if sent_start < end {
                    sentences.push(sent_start..end);
                    last_terminated = true;
                }
                sent_start = skip_ws(paragraph, end);
                idx = sent_start;
                continue;
            }
        }

        idx += ch_len;
    }

    if sent_start < len {
        let trimmed_end = trim_trailing_ws(paragraph, sent_start, len);
        if sent_start < trimmed_end {
            sentences.push(sent_start..trimmed_end);
            last_terminated = false;
        }
    }

    (sentences, last_terminated)
}

fn skip_ws(s: &str, mut idx: usize) -> usize {
    while idx < s.len() {
        let ch = s[idx..].chars().next().unwrap();
        if ch.is_whitespace() {
            idx += ch.len_utf8();
        } else {
            break;
        }
    }
    idx
}

fn trim_trailing_ws(s: &str, start: usize, end: usize) -> usize {
    let slice = &s[start..end];
    let trimmed = slice.trim_end();
    start + trimmed.len()
}

fn is_sentence_terminator(ch: char) -> bool {
    matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | '…')
}

fn is_closing_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '"' | '\'' | ')' | ']' | '}' | '”' | '’' | '*' | '_' | '`' | '~'
    )
}

fn is_ordered_list_prefix(paragraph: &str, dot_idx: usize) -> bool {
    let line_start = paragraph[..dot_idx].rfind('\n').map(|p| p + 1).unwrap_or(0);
    let prefix = paragraph[line_start..dot_idx].trim_start_matches([' ', '\t', '>']);
    !prefix.is_empty() && prefix.len() <= 9 && prefix.bytes().all(|b| b.is_ascii_digit())
}

fn is_common_abbreviation(paragraph: &str, dot_idx: usize) -> bool {
    const ABBREVIATIONS: &[&str] = &[
        "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "vs", "etc", "fig", "no", "inc", "ltd",
        "e.g", "i.e", "u.s", "u.k", "a.m", "p.m",
    ];

    let before = &paragraph[..dot_idx];
    let token_start = before
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '*' | '_'))
        .map(|p| p + before[p..].chars().next().unwrap().len_utf8())
        .unwrap_or(0);
    let token = &before[token_start..];
    if token.is_empty() {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    ABBREVIATIONS.contains(&lower.as_str())
}

// ---------------------------------------------------------------------------
// Rendered Mode (Live Preview): Block Metadata, Active Reveal & Projection
// ---------------------------------------------------------------------------

fn summarize_frontmatter(text: &str, line_ranges: &[LineRange], fm: &FrontmatterSpan) -> String {
    let mut field_count = 0usize;
    let mut title: Option<String> = None;

    for line_idx in (fm.line_range.start + 1)..fm.line_range.end.saturating_sub(1) {
        let line = text[line_ranges[line_idx].content.clone()].trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = line.split_once(':') {
            let k = key.trim();
            if !k.is_empty() && !k.starts_with('-') {
                field_count += 1;
                if title.is_none() && k.eq_ignore_ascii_case("title") {
                    let v = val.trim().trim_matches('"').trim_matches('\'').trim();
                    if !v.is_empty() {
                        title = Some(v.to_string());
                    }
                }
            }
        }
    }

    match (title, field_count) {
        (Some(t), n) if n > 1 => format!("YAML · {t} (+{})", n - 1),
        (Some(t), _) => format!("YAML · {t}"),
        (None, 0) => "YAML".to_string(),
        (None, 1) => "YAML · 1 field".to_string(),
        (None, n) => format!("YAML · {n} fields"),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_table_block(
    text: &str,
    line_ranges: &[LineRange],
    lines: &[LineMeta],
    runs: &[StyledRun],
    links: &[LineLink],
    alignments: Vec<TableAlignment>,
    header_lines: &[usize],
    delimiter_line: Option<usize>,
    body_lines: &[usize],
) -> Option<TableBlock> {
    let first_line = header_lines
        .first()
        .copied()
        .or(delimiter_line)
        .or_else(|| body_lines.first().copied())?;
    let last_line = body_lines
        .last()
        .copied()
        .or(delimiter_line)
        .or_else(|| header_lines.last().copied())?
        .max(first_line);

    let line_range = first_line..(last_line + 1);
    let mut row_specs: Vec<(usize, bool)> =
        Vec::with_capacity(header_lines.len() + body_lines.len());
    for &l in header_lines {
        row_specs.push((l, true));
    }
    for &l in body_lines {
        row_specs.push((l, false));
    }
    if row_specs.is_empty() {
        return None;
    }

    let mut raw_rows: Vec<(usize, bool, Vec<TableCell>)> = Vec::with_capacity(row_specs.len());
    let mut max_cols = alignments.len();

    for (line_idx, is_header) in row_specs {
        let lr = line_ranges.get(line_idx)?;
        let line_str = &text[lr.content.clone()];
        let meta = lines.get(line_idx).copied().unwrap_or_default();
        let line_runs = &runs[meta.runs_start as usize..meta.runs_end as usize];
        let link_start = links.partition_point(|l| l.line_idx < line_idx);
        let link_end = links.partition_point(|l| l.line_idx <= line_idx);
        let line_links = &links[link_start..link_end];

        let cell_ranges = split_table_cells(line_str);
        max_cols = max_cols.max(cell_ranges.len());
        let cells: Vec<TableCell> = cell_ranges
            .into_iter()
            .map(|raw_range| {
                project_table_cell(line_str, raw_range, line_runs, line_links, is_header)
            })
            .collect();
        raw_rows.push((line_idx, is_header, cells));
    }

    if max_cols == 0 {
        return None;
    }

    let mut norm_alignments = alignments;
    while norm_alignments.len() < max_cols {
        norm_alignments.push(TableAlignment::Left);
    }

    let mut rows = Vec::with_capacity(raw_rows.len());
    for (line_idx, is_header, mut cells) in raw_rows {
        let fallback_end = line_ranges
            .get(line_idx)
            .map(|lr| lr.content.len())
            .unwrap_or(0);
        while cells.len() < max_cols {
            cells.push(TableCell {
                raw_range: fallback_end..fallback_end,
                display_text: String::new(),
                runs: Vec::new(),
                links: Vec::new(),
            });
        }
        cells.truncate(max_cols);
        rows.push(TableRowData {
            line_idx,
            is_header,
            cells,
        });
    }

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    line_range.hash(&mut hasher);
    norm_alignments.hash(&mut hasher);
    for row in &rows {
        row.line_idx.hash(&mut hasher);
        row.is_header.hash(&mut hasher);
        for cell in &row.cells {
            cell.display_text.hash(&mut hasher);
            cell.runs.hash(&mut hasher);
            cell.links.hash(&mut hasher);
        }
    }
    let fingerprint = hasher.finish();

    Some(TableBlock {
        line_range,
        alignments: norm_alignments,
        rows,
        fingerprint,
    })
}

/// Split a GFM table row into trimmed line-local byte ranges for each cell,
/// respecting escaped pipes `\|` and inline code spans `` `a|b` ``.
fn split_table_cells(line: &str) -> Vec<Range<usize>> {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    let mut end = bytes.len();

    // Trim outer ASCII spaces/tabs.
    while start < end && (bytes[start] == b' ' || bytes[start] == b'\t') {
        start += 1;
    }
    while end > start && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\t') {
        end -= 1;
    }
    if start >= end {
        return Vec::new();
    }

    // Strip optional leading and trailing unescaped pipes.
    if bytes[start] == b'|' {
        start += 1;
    }
    if end > start && bytes[end - 1] == b'|' {
        let mut backslashes = 0usize;
        let mut k = end - 1;
        while k > start && bytes[k - 1] == b'\\' {
            backslashes += 1;
            k -= 1;
        }
        if backslashes.is_multiple_of(2) {
            end -= 1;
        }
    }

    let mut cells = Vec::new();
    let mut cell_start = start;
    let mut i = start;

    while i < end {
        let b = bytes[i];
        if b == b'\\' && i + 1 < end {
            i += 2;
            continue;
        }
        if b == b'|' {
            cells.push(trim_ascii_range(bytes, cell_start, i));
            cell_start = i + 1;
        }
        i += 1;
    }
    cells.push(trim_ascii_range(bytes, cell_start, end));
    cells
}

fn trim_ascii_range(bytes: &[u8], mut s: usize, mut e: usize) -> Range<usize> {
    while s < e && (bytes[s] == b' ' || bytes[s] == b'\t') {
        s += 1;
    }
    while e > s && (bytes[e - 1] == b' ' || bytes[e - 1] == b'\t') {
        e -= 1;
    }
    s..e
}

fn project_table_cell(
    line_str: &str,
    raw_range: Range<usize>,
    line_runs: &[StyledRun],
    line_links: &[LineLink],
    is_header: bool,
) -> TableCell {
    let mut display_text = String::with_capacity(raw_range.len());
    let mut out_runs: Vec<StyledRun> = Vec::new();
    let mut segments: Vec<OffsetSegment> = Vec::new();

    if !raw_range.is_empty() && raw_range.end <= line_str.len() {
        for run in line_runs {
            if run.end <= raw_range.start {
                continue;
            }
            if run.start >= raw_range.end {
                break;
            }
            let s = run.start.max(raw_range.start);
            let e = run.end.min(raw_range.end);
            if s >= e || !line_str.is_char_boundary(s) || !line_str.is_char_boundary(e) {
                continue;
            }
            if is_hidden_in_rendered(run.flags) {
                continue;
            }
            let mut flags = run.flags;
            if is_header {
                flags |= StyleFlags::BOLD;
            }
            let slice = &line_str[s..e];
            let decode_entities = entities_decodable(flags, LineKind::TableRow);
            // Per GFM table spec, `\|` unescapes to `|` everywhere in a cell (including code spans).
            if slice.contains("\\|") {
                let mut pos = s;
                let bytes = line_str.as_bytes();
                while pos < e {
                    if pos + 1 < e && bytes[pos] == b'\\' && bytes[pos + 1] == b'|' {
                        let d_start = display_text.len();
                        display_text.push('|');
                        let d_end = display_text.len();
                        push_styled_run(&mut out_runs, d_start, d_end, flags);
                        segments.push(OffsetSegment {
                            raw_start: pos,
                            raw_end: pos + 2,
                            display_start: d_start,
                            display_end: d_end,
                        });
                        pos += 2;
                    } else {
                        let chunk_start = pos;
                        while pos < e
                            && !(pos + 1 < e && bytes[pos] == b'\\' && bytes[pos + 1] == b'|')
                        {
                            pos += 1;
                        }
                        if pos > chunk_start
                            && line_str.is_char_boundary(chunk_start)
                            && line_str.is_char_boundary(pos)
                        {
                            push_cell_text_chunk(
                                line_str,
                                chunk_start,
                                pos,
                                flags,
                                decode_entities,
                                &mut display_text,
                                &mut out_runs,
                                &mut segments,
                            );
                        }
                    }
                }
            } else {
                push_cell_text_chunk(
                    line_str,
                    s,
                    e,
                    flags,
                    decode_entities,
                    &mut display_text,
                    &mut out_runs,
                    &mut segments,
                );
            }
        }
    }

    let mut cell_links = Vec::new();
    for link in line_links {
        if link.text_range.end <= raw_range.start || link.text_range.start >= raw_range.end {
            continue;
        }
        let s = link.text_range.start.max(raw_range.start);
        let e = link.text_range.end.min(raw_range.end);
        if let Some(disp) = map_raw_range_to_display(&segments, s, e, display_text.len()) {
            cell_links.push(ProjectedLink {
                display_range: disp,
                url: link.url.clone(),
                kind: link.kind,
            });
        }
    }

    TableCell {
        raw_range,
        display_text,
        runs: out_runs,
        links: cell_links,
    }
}

/// Determines which logical lines render as raw styled Markdown vs. rendered preview
/// when Rendered Mode is enabled.
///
/// Follows the rule: reveal the whole block for GFM tables and leading YAML frontmatter
/// whenever the cursor or Visual selection touches them; reveal line-by-line everywhere else.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActiveReveal {
    /// Exclusive logical line range directly covered by cursor or Visual selection.
    pub selected_lines: Range<usize>,
    /// Whole YAML frontmatter line range if `selected_lines` intersects it.
    pub revealed_frontmatter: Option<Range<usize>>,
    /// Whole GFM table line ranges intersected by `selected_lines`.
    pub revealed_tables: Vec<Range<usize>>,
    /// Whole display math block line ranges intersected by `selected_lines`.
    pub revealed_math_blocks: Vec<Range<usize>>,
}

impl ActiveReveal {
    /// Compute the active raw-reveal set for the current cursor and optional Visual selection.
    pub fn compute(
        buffer: &TextBuffer,
        doc: &MarkdownDocument,
        visual_range: Option<Range<usize>>,
    ) -> Self {
        let total_lines = buffer.len_lines().max(1);
        let cursor_line = buffer
            .byte_to_line(buffer.cursor())
            .min(total_lines.saturating_sub(1));

        let selected_lines = if let Some(sel) = visual_range
            && !sel.is_empty()
        {
            let s_line = buffer
                .byte_to_line(sel.start)
                .min(total_lines.saturating_sub(1));
            let e_line = buffer
                .byte_to_line(sel.end.saturating_sub(1))
                .min(total_lines.saturating_sub(1));
            let lo = s_line.min(e_line).min(cursor_line);
            let hi = s_line.max(e_line).max(cursor_line);
            lo..(hi + 1)
        } else {
            cursor_line..(cursor_line + 1)
        };

        let revealed_frontmatter = doc
            .frontmatter()
            .filter(|fm| ranges_overlap(&selected_lines, &fm.line_range))
            .map(|fm| fm.line_range.clone());

        let mut revealed_tables = Vec::new();
        let first_idx = doc
            .tables()
            .partition_point(|t| t.line_range.end <= selected_lines.start);
        for table in &doc.tables()[first_idx..] {
            if table.line_range.start >= selected_lines.end {
                break;
            }
            if ranges_overlap(&selected_lines, &table.line_range) {
                revealed_tables.push(table.line_range.clone());
            }
        }

        let mut revealed_math_blocks = Vec::new();
        let first_math = doc
            .math_blocks()
            .partition_point(|m| m.line_range.end <= selected_lines.start);
        for mb in &doc.math_blocks()[first_math..] {
            if mb.line_range.start >= selected_lines.end {
                break;
            }
            if ranges_overlap(&selected_lines, &mb.line_range) {
                revealed_math_blocks.push(mb.line_range.clone());
            }
        }

        Self {
            selected_lines,
            revealed_frontmatter,
            revealed_tables,
            revealed_math_blocks,
        }
    }

    /// Returns `true` if `line_idx` should render in Styled Raw Markdown mode.
    #[inline]
    pub fn is_line_raw(&self, line_idx: usize) -> bool {
        if self.selected_lines.contains(&line_idx) {
            return true;
        }
        if let Some(fm) = &self.revealed_frontmatter
            && fm.contains(&line_idx)
        {
            return true;
        }
        self.revealed_tables.iter().any(|r| r.contains(&line_idx))
            || self
                .revealed_math_blocks
                .iter()
                .any(|r| r.contains(&line_idx))
    }
}

#[inline]
fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Unordered list bullet glyph chosen by nesting indentation depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderedBullet {
    Disc,
    Circle,
    Square,
}

impl RenderedBullet {
    pub const fn for_indent_cols(indent_cols: usize) -> Self {
        match indent_cols {
            0..=1 => Self::Disc,
            2..=3 => Self::Circle,
            _ => Self::Square,
        }
    }

    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Disc => "•",
            Self::Circle => "◦",
            Self::Square => "▪",
        }
    }
}

/// Drawn 0px task checkbox state for a rendered task list line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RenderedCheckbox {
    /// Leading indentation columns before the checkbox (each space = 1, tab = 2).
    pub indent_cols: usize,
    /// Document-level byte offset of the inner checkbox character (` `, `x`, or `X`).
    pub doc_check_byte: usize,
    pub checked: bool,
}

/// Bidirectional byte mapping segment between raw line text and rendered display text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OffsetSegment {
    pub raw_start: usize,
    pub raw_end: usize,
    pub display_start: usize,
    pub display_end: usize,
}

/// Projected representation of a non-raw logical line in Rendered Mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderedLineContent {
    /// Regular rendered text line (headings, prose, lists, blockquotes, code body).
    Text {
        display_text: String,
        runs: Vec<StyledRun>,
        segments: Vec<OffsetSegment>,
        blockquote_depth: u8,
        checkbox: Option<RenderedCheckbox>,
        links: Vec<ProjectedLink>,
    },
    /// Full-width horizontal rule (`---`, `***`, `___`).
    HorizontalRule,
    /// Opening fenced code block header strip (raw ` ```lang ` hidden).
    CodeFenceOpen { language: Option<String> },
    /// Closing fenced code block bottom frame cap (raw ` ``` ` hidden).
    CodeFenceClose,
    /// Opening display math `$$` frame cap.
    MathFenceOpen,
    /// Closing display math `$$` frame cap.
    MathFenceClose,
    /// Rendered GFM Alert / Callout header strip (`> [!NOTE] ...`).
    CalloutHeader {
        kind: CalloutKind,
        title: String,
        blockquote_depth: u8,
    },
    /// Standalone image card (`![alt](path)`).
    ImageBlock { alt: String, url: String },
    /// Compact collapsed YAML frontmatter header bar (line 0 when cursor is outside frontmatter).
    FrontmatterCollapsed { summary: String },
    /// Zero-height collapsed line (frontmatter tail, table non-anchor rows, setext underline).
    Collapsed,
}

#[inline]
fn is_hidden_in_rendered(flags: StyleFlags) -> bool {
    flags.contains(StyleFlags::SYNTAX_MARKER)
        || flags.contains(StyleFlags::HEADING_MARKER)
        || flags.contains(StyleFlags::HTML_COMMENT)
        || (flags.contains(StyleFlags::LINK_URL) && !flags.contains(StyleFlags::AUTOLINK))
}

fn push_styled_run(out: &mut Vec<StyledRun>, start: usize, end: usize, flags: StyleFlags) {
    if start >= end {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.flags == flags
        && last.end == start
    {
        last.end = end;
    } else {
        out.push(StyledRun { start, end, flags });
    }
}

fn count_indent_cols(bytes: &[u8]) -> usize {
    let mut cols = 0usize;
    for &b in bytes {
        match b {
            b' ' => cols += 1,
            b'\t' => cols += 2,
            _ => break,
        }
    }
    cols
}

/// Absolute content bounds of an inline code span (`content` is the raw text between delimiters,
/// starting at document byte `base`). CommonMark strips one space from each side when both are
/// present and the span is not entirely spaces; those spaces are syntax, not visible code.
fn inline_code_content_bounds(content: &str, base: usize) -> (usize, usize) {
    let padded = content.len() >= 2
        && content.starts_with(' ')
        && content.ends_with(' ')
        && content.bytes().any(|b| b != b' ');
    if padded {
        (base + 1, base + content.len() - 1)
    } else {
        (base, base + content.len())
    }
}

/// Length in bytes of a syntactically valid character reference (`&amp;`, `&#65;`, `&#x41;`)
/// starting at `bytes[0]`, including the trailing `;`.
fn entity_ref_len(bytes: &[u8]) -> Option<usize> {
    if bytes.first() != Some(&b'&') {
        return None;
    }
    let rest = &bytes[1..];
    let semi = rest.iter().take(34).position(|&b| b == b';')?;
    let body = &rest[..semi];
    let valid = if let Some(num) = body.strip_prefix(b"#") {
        match num.strip_prefix(b"x").or_else(|| num.strip_prefix(b"X")) {
            Some(hex) => (1..=6).contains(&hex.len()) && hex.iter().all(u8::is_ascii_hexdigit),
            None => (1..=7).contains(&num.len()) && num.iter().all(u8::is_ascii_digit),
        }
    } else {
        (2..=32).contains(&body.len())
            && body[0].is_ascii_alphabetic()
            && body.iter().all(u8::is_ascii_alphanumeric)
    };
    valid.then_some(semi + 2)
}

/// Decode a single character reference per CommonMark §2.5.
///
/// Numeric references (`&#65;`, `&#x41;`) are decoded directly; named HTML5 entities (`&amp;`,
/// `&copy;`) delegate to `pulldown_cmark` wrapped in sentinel characters so whitespace entities
/// (such as `&Tab;`) are never trimmed. Returns `None` for unknown names or line-break entities
/// (`\n`/`\r`), which would break single-line layout.
fn decode_entity(raw: &str) -> Option<String> {
    let body = raw.strip_prefix('&')?.strip_suffix(';')?;
    if let Some(num) = body.strip_prefix('#') {
        let code_point = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        let ch = if code_point == 0 {
            '\u{FFFD}'
        } else {
            char::from_u32(code_point).unwrap_or('\u{FFFD}')
        };
        if matches!(ch, '\n' | '\r') {
            return None;
        }
        return Some(ch.to_string());
    }

    let wrapped = format!("a{raw}a");
    let mut out = String::with_capacity(8);
    for event in Parser::new(&wrapped) {
        match event {
            Event::Text(t) => out.push_str(&t),
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph) => {}
            _ => return None,
        }
    }
    let decoded = out.strip_prefix('a')?.strip_suffix('a')?;
    if decoded.is_empty() || decoded == raw || decoded.contains(['\n', '\r']) {
        return None;
    }
    Some(decoded.to_string())
}

/// A `&` preceded by an odd number of backslashes is an escaped literal, not a reference.
fn is_escaped_at(bytes: &[u8], pos: usize) -> bool {
    bytes[..pos]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count()
        % 2
        == 1
}

fn push_plain_display_segment(
    line: &str,
    start: usize,
    end: usize,
    display: &mut String,
    segments: &mut Vec<OffsetSegment>,
) {
    if start >= end {
        return;
    }
    let d_start = display.len();
    display.push_str(&line[start..end]);
    segments.push(OffsetSegment {
        raw_start: start,
        raw_end: end,
        display_start: d_start,
        display_end: display.len(),
    });
}

/// Append `line[s..e]` to `display`, replacing character references (`&amp;`) with the characters
/// they encode and recording offset segments so raw/display mapping stays exact.
fn push_decoded_entities(
    line: &str,
    s: usize,
    e: usize,
    display: &mut String,
    segments: &mut Vec<OffsetSegment>,
) {
    let bytes = line.as_bytes();
    let mut pos = s;
    let mut plain_start = s;
    while pos < e {
        if bytes[pos] == b'&'
            && !is_escaped_at(bytes, pos)
            && let Some(len) = entity_ref_len(&bytes[pos..e])
            && let Some(decoded) = decode_entity(&line[pos..pos + len])
        {
            push_plain_display_segment(line, plain_start, pos, display, segments);
            let d_start = display.len();
            display.push_str(&decoded);
            segments.push(OffsetSegment {
                raw_start: pos,
                raw_end: pos + len,
                display_start: d_start,
                display_end: display.len(),
            });
            pos += len;
            plain_start = pos;
            continue;
        }
        pos += 1;
    }
    push_plain_display_segment(line, plain_start, e, display, segments);
}

#[allow(clippy::too_many_arguments)]
fn push_cell_text_chunk(
    line_str: &str,
    start: usize,
    end: usize,
    flags: StyleFlags,
    decode_entities: bool,
    display_text: &mut String,
    out_runs: &mut Vec<StyledRun>,
    segments: &mut Vec<OffsetSegment>,
) {
    let d_start = display_text.len();
    let slice = &line_str[start..end];
    if decode_entities && slice.contains('&') {
        push_decoded_entities(line_str, start, end, display_text, segments);
    } else {
        display_text.push_str(slice);
        segments.push(OffsetSegment {
            raw_start: start,
            raw_end: end,
            display_start: d_start,
            display_end: display_text.len(),
        });
    }
    let d_end = display_text.len();
    push_styled_run(out_runs, d_start, d_end, flags);
}

/// Bitmask of style flags where HTML character references must remain literal text.
const ENTITY_OPAQUE_BITS: u32 = StyleFlags::INLINE_CODE.bits()
    | StyleFlags::CODE_BLOCK.bits()
    | StyleFlags::INLINE_MATH.bits()
    | StyleFlags::DISPLAY_MATH.bits()
    | StyleFlags::FRONTMATTER.bits()
    | StyleFlags::HTML_COMMENT.bits()
    | StyleFlags::AUTOLINK.bits()
    | StyleFlags::LINK_URL.bits()
    | StyleFlags::CODE_KEYWORD.bits()
    | StyleFlags::CODE_STRING.bits()
    | StyleFlags::CODE_COMMENT.bits()
    | StyleFlags::CODE_NUMBER.bits();

/// Character references decode only in prose: never inside code, math, frontmatter, autolinks, or comments.
#[inline]
fn entities_decodable(flags: StyleFlags, kind: LineKind) -> bool {
    !kind.is_code_block()
        && !kind.is_math_block()
        && !kind.is_frontmatter()
        && (flags.bits() & ENTITY_OPAQUE_BITS) == 0
}

/// Project a logical line into its Rendered Mode representation (when NOT raw-revealed).
pub fn project_rendered_line(
    line_text: &str,
    line_idx: usize,
    doc: &MarkdownDocument,
) -> RenderedLineContent {
    let meta = doc.line_meta(line_idx);

    // 1. Collapsed YAML frontmatter block.
    if let Some(fm) = doc.frontmatter()
        && fm.line_range.contains(&line_idx)
    {
        if line_idx == fm.line_range.start {
            return RenderedLineContent::FrontmatterCollapsed {
                summary: doc.frontmatter_summary().unwrap_or("YAML").to_string(),
            };
        }
        return RenderedLineContent::Collapsed;
    }

    // 2. Non-anchor lines of a rendered GFM table collapse to 0px (anchor line renders the grid).
    if let Some(table) = doc.table_at_line(line_idx)
        && line_idx > table.line_range.start
    {
        return RenderedLineContent::Collapsed;
    }

    // 3. Block-level special lines.
    match meta.kind {
        LineKind::HorizontalRule => return RenderedLineContent::HorizontalRule,
        LineKind::SetextUnderline | LineKind::LinkReferenceDef => {
            return RenderedLineContent::Collapsed;
        }
        LineKind::CalloutHeader { kind } => {
            let title = doc
                .callout_at_line(line_idx)
                .map(|c| c.title.clone())
                .unwrap_or_else(|| kind.default_title().to_string());
            return RenderedLineContent::CalloutHeader {
                kind,
                title,
                blockquote_depth: meta.blockquote_depth,
            };
        }
        LineKind::StandaloneImage => {
            if let Some(img) = doc.image_on_line(line_idx) {
                return RenderedLineContent::ImageBlock {
                    alt: img.alt.clone(),
                    url: img.url.clone(),
                };
            }
        }
        LineKind::MathFence => {
            if let Some(mb) = doc.math_block_at_line(line_idx) {
                if mb.has_open_delim && line_idx == mb.line_range.start {
                    return RenderedLineContent::MathFenceOpen;
                }
                if mb.has_close_delim && line_idx + 1 == mb.line_range.end {
                    return RenderedLineContent::MathFenceClose;
                }
            }
            return RenderedLineContent::MathFenceClose;
        }
        LineKind::CodeFence => {
            if let Some(cb) = doc.code_block_at_line(line_idx) {
                if cb.has_opening_fence && line_idx == cb.line_range.start {
                    return RenderedLineContent::CodeFenceOpen {
                        language: cb.language.clone(),
                    };
                }
                if cb.has_closing_fence && line_idx + 1 == cb.line_range.end {
                    return RenderedLineContent::CodeFenceClose;
                }
            }
            return RenderedLineContent::CodeFenceClose;
        }
        _ => {}
    }

    let bytes = line_text.as_bytes();
    let line_runs = doc.line_runs(line_idx);
    let mut start_byte = 0usize;

    // 4. Strip leading blockquote `> ` markers (the canvas draws crisp accent bars + indentation).
    if meta.blockquote_depth > 0 {
        start_byte = skip_blockquote_prefix_bytes(bytes);
    }

    // 5. Handle ATX heading leading spaces before `#` and trailing spaces before closing `##`.
    let mut end_byte = line_text.len();
    if matches!(meta.kind, LineKind::AtxHeading { .. }) {
        // Trim leading indentation before opening `#`.
        let mut p = start_byte;
        while p < end_byte && (bytes[p] == b' ' || bytes[p] == b'\t') {
            p += 1;
        }
        if p < end_byte && bytes[p] == b'#' {
            start_byte = p;
        }
        // If there are closing HEADING_MARKER hashes at the end, strip spaces directly preceding them.
        if let Some(last_run) = line_runs.last()
            && last_run.flags.contains(StyleFlags::HEADING_MARKER)
            && last_run.start > start_byte
        {
            let mut trim_end = last_run.start;
            while trim_end > start_byte
                && (bytes[trim_end - 1] == b' ' || bytes[trim_end - 1] == b'\t')
            {
                trim_end -= 1;
            }
            end_byte = trim_end;
        }
    }

    // 6. Check for task list checkbox (`- [ ] ` / `- [x] `).
    let mut checkbox: Option<RenderedCheckbox> = None;
    if let Some(tc) = doc.task_checkbox_on_line(line_idx)
        && tc.bracket_range.start >= start_byte
        && tc.bracket_range.end <= end_byte
    {
        let indent_cols = count_indent_cols(&bytes[start_byte..tc.bracket_range.start]);
        let mut after = tc.bracket_range.end;
        if after < end_byte && (bytes[after] == b' ' || bytes[after] == b'\t') {
            after += 1;
        }
        checkbox = Some(RenderedCheckbox {
            indent_cols,
            doc_check_byte: tc.doc_check_byte,
            checked: tc.checked,
        });
        start_byte = after;
    }

    // 7. Check for unordered list bullet replacement (`-`/`*`/`+` → `•`/`◦`/`▪`) when not a task item.
    let mut unordered_marker_range: Option<(Range<usize>, RenderedBullet)> = None;
    if checkbox.is_none() {
        for run in line_runs {
            if run.start < start_byte || run.end > end_byte {
                continue;
            }
            if run.flags.contains(StyleFlags::LIST_MARKER) && run.end - run.start == 1 {
                let b = bytes[run.start];
                if matches!(b, b'-' | b'*' | b'+') {
                    // Verify only whitespace precedes this marker since `start_byte`.
                    if bytes[start_byte..run.start]
                        .iter()
                        .all(|&c| c == b' ' || c == b'\t')
                    {
                        let indent_cols = count_indent_cols(&bytes[start_byte..run.start]);
                        unordered_marker_range = Some((
                            run.start..run.end,
                            RenderedBullet::for_indent_cols(indent_cols),
                        ));
                    }
                }
                break;
            }
        }
    }

    let mut display_text = String::with_capacity(end_byte.saturating_sub(start_byte));
    let mut out_runs: Vec<StyledRun> = Vec::with_capacity(line_runs.len());
    let mut segments: Vec<OffsetSegment> = Vec::with_capacity(line_runs.len());

    for run in line_runs {
        if run.end <= start_byte {
            continue;
        }
        if run.start >= end_byte {
            break;
        }
        let s = run.start.max(start_byte);
        let e = run.end.min(end_byte);
        if s >= e || !line_text.is_char_boundary(s) || !line_text.is_char_boundary(e) {
            continue;
        }

        if let Some((ref marker_range, bullet)) = unordered_marker_range
            && s == marker_range.start
            && e == marker_range.end
        {
            let d_start = display_text.len();
            display_text.push_str(bullet.glyph());
            let d_end = display_text.len();
            push_styled_run(&mut out_runs, d_start, d_end, run.flags);
            segments.push(OffsetSegment {
                raw_start: s,
                raw_end: e,
                display_start: d_start,
                display_end: d_end,
            });
            continue;
        }

        if is_hidden_in_rendered(run.flags) {
            continue;
        }

        let mut effective_flags = run.flags;
        if checkbox.is_some_and(|cb| cb.checked) {
            effective_flags |= StyleFlags::STRIKETHROUGH | StyleFlags::TASK_CHECKED;
        }

        let slice = &line_text[s..e];
        let d_start = display_text.len();
        if effective_flags.contains(StyleFlags::INLINE_MATH)
            || effective_flags.contains(StyleFlags::DISPLAY_MATH)
        {
            push_pretty_latex_math(slice, s, &mut display_text, &mut segments);
        } else if effective_flags.contains(StyleFlags::FOOTNOTE_REF)
            && meta.kind != LineKind::FootnoteDefinition
        {
            let badge = format_footnote_badge(slice);
            display_text.push_str(&badge);
            let d_end = display_text.len();
            segments.push(OffsetSegment {
                raw_start: s,
                raw_end: e,
                display_start: d_start,
                display_end: d_end,
            });
        } else if effective_flags.contains(StyleFlags::FOOTNOTE_REF)
            && meta.kind == LineKind::FootnoteDefinition
        {
            display_text.push_str(slice);
            display_text.push('.');
            let d_end = display_text.len();
            segments.push(OffsetSegment {
                raw_start: s,
                raw_end: e,
                display_start: d_start,
                display_end: d_end,
            });
        } else if effective_flags.contains(StyleFlags::SUPERSCRIPT) {
            push_unicode_script(slice, s, true, &mut display_text, &mut segments);
        } else if effective_flags.contains(StyleFlags::SUBSCRIPT) {
            push_unicode_script(slice, s, false, &mut display_text, &mut segments);
        } else if slice.contains('&') && entities_decodable(effective_flags, meta.kind) {
            push_decoded_entities(line_text, s, e, &mut display_text, &mut segments);
        } else {
            display_text.push_str(slice);
            let d_end = display_text.len();
            segments.push(OffsetSegment {
                raw_start: s,
                raw_end: e,
                display_start: d_start,
                display_end: d_end,
            });
        }
        let d_end = display_text.len();
        push_styled_run(&mut out_runs, d_start, d_end, effective_flags);
    }

    let mut projected_links = Vec::new();
    for link in doc.links_on_line(line_idx) {
        if link.text_range.end <= start_byte || link.text_range.start >= end_byte {
            continue;
        }
        let s = link.text_range.start.max(start_byte);
        let e = link.text_range.end.min(end_byte);
        if let Some(disp) = map_raw_range_to_display(&segments, s, e, display_text.len()) {
            projected_links.push(ProjectedLink {
                display_range: disp,
                url: link.url.clone(),
                kind: link.kind,
            });
        }
    }

    RenderedLineContent::Text {
        display_text,
        runs: out_runs,
        segments,
        blockquote_depth: meta.blockquote_depth,
        checkbox,
        links: projected_links,
    }
}

/// Map a byte offset in projected `display_text` back to the closest line-local raw byte offset.
pub fn map_display_to_raw(
    segments: &[OffsetSegment],
    display_byte: usize,
    raw_len: usize,
) -> usize {
    if segments.is_empty() {
        return 0;
    }
    let idx = segments.partition_point(|s| s.display_end <= display_byte);
    if idx >= segments.len() {
        return segments
            .last()
            .map(|s| s.raw_end)
            .unwrap_or(raw_len)
            .min(raw_len);
    }
    let seg = &segments[idx];
    if display_byte <= seg.display_start {
        return seg.raw_start.min(raw_len);
    }
    let raw_span = seg.raw_end.saturating_sub(seg.raw_start);
    let disp_span = seg.display_end.saturating_sub(seg.display_start);
    if raw_span == disp_span {
        (seg.raw_start + (display_byte - seg.display_start)).min(raw_len)
    } else if display_byte - seg.display_start <= disp_span / 2 {
        seg.raw_start.min(raw_len)
    } else {
        seg.raw_end.min(raw_len)
    }
}

/// Map a raw line-local byte range `raw_start..raw_end` to its display byte range in `display_text`.
/// Returns `None` if the raw range maps to an empty display span (e.g. purely hidden syntax markers).
pub fn map_raw_range_to_display(
    segments: &[OffsetSegment],
    raw_start: usize,
    raw_end: usize,
    display_len: usize,
) -> Option<Range<usize>> {
    if segments.is_empty() || raw_start >= raw_end {
        return None;
    }
    let d_start = {
        let idx = segments.partition_point(|s| s.raw_end <= raw_start);
        if idx >= segments.len() {
            display_len
        } else {
            let seg = &segments[idx];
            if raw_start <= seg.raw_start {
                seg.display_start
            } else {
                let raw_span = seg.raw_end - seg.raw_start;
                let disp_span = seg.display_end - seg.display_start;
                if raw_span == disp_span {
                    seg.display_start + (raw_start - seg.raw_start)
                } else {
                    seg.display_start
                }
            }
        }
    };
    let d_end = {
        let idx = segments.partition_point(|s| s.raw_start < raw_end);
        if idx == 0 {
            0
        } else {
            let seg = &segments[idx - 1];
            if raw_end >= seg.raw_end {
                seg.display_end
            } else {
                let raw_span = seg.raw_end - seg.raw_start;
                let disp_span = seg.display_end - seg.display_start;
                if raw_span == disp_span {
                    seg.display_start + (raw_end - seg.raw_start)
                } else {
                    seg.display_end
                }
            }
        }
    };
    let clamped_start = d_start.min(display_len);
    let clamped_end = d_end.min(display_len);
    (clamped_start < clamped_end).then_some(clamped_start..clamped_end)
}

/// Validate whether a link destination URL is safe to open with macOS `open`.
pub fn is_safe_open_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{Selection, TextBuffer, generate_synthetic_markdown};
    use std::time::Instant;

    /// Verify that for every logical line in `buf`, `doc.line_runs(i)` forms an exact,
    /// contiguous, non-overlapping partition of `0..line_text.len()` on valid UTF-8 boundaries.
    fn assert_run_invariants(buf: &TextBuffer, doc: &MarkdownDocument) {
        assert_eq!(doc.len_lines(), buf.len_lines());
        for line_idx in 0..buf.len_lines() {
            let line = buf.line_text(line_idx);
            let runs = doc.line_runs(line_idx);
            if line.is_empty() {
                assert!(
                    runs.is_empty(),
                    "line {line_idx} is empty but had runs: {runs:?}"
                );
                continue;
            }
            let mut cursor = 0usize;
            for run in runs {
                assert_eq!(
                    run.start, cursor,
                    "gap/overlap on line {line_idx} ({line:?}): {runs:?}"
                );
                assert!(
                    run.start < run.end && run.end <= line.len(),
                    "invalid run bounds {run:?} for line len {} on line {line_idx}",
                    line.len()
                );
                assert!(line.is_char_boundary(run.start));
                assert!(line.is_char_boundary(run.end));
                cursor = run.end;
            }
            assert_eq!(
                cursor,
                line.len(),
                "runs did not reach end of line {line_idx} ({line:?}): {runs:?}"
            );
        }
    }

    fn run_flags_at<'a>(line: &'a str, runs: &'a [StyledRun], needle: &str) -> StyleFlags {
        let pos = line
            .find(needle)
            .unwrap_or_else(|| panic!("'{needle}' not found in '{line}'"));
        let end = pos + needle.len();
        let run = runs
            .iter()
            .find(|r| r.start <= pos && r.end >= end)
            .unwrap_or_else(|| {
                panic!("no single run covering '{needle}' ({pos}..{end}) in {runs:?}")
            });
        run.flags
    }

    #[test]
    fn yaml_frontmatter_offsets_and_unicode_body_mapping() {
        let text = "---\ntitle: 日本語 ✍️\nauthor: Ada\n---\n# Heading\nBody text.\n";
        let buf = TextBuffer::from_str(text);
        let doc = MarkdownDocument::parse(text, 1);
        assert_run_invariants(&buf, &doc);

        let fm = doc.frontmatter().expect("expected frontmatter");
        let expected_end = "---\ntitle: 日本語 ✍️\nauthor: Ada\n---\n".len();
        assert_eq!(fm.byte_range, 0..expected_end);
        assert_eq!(fm.line_range, 0..4);
        assert_eq!(fm.content_start_offset, expected_end);
        assert_eq!(doc.content_start_offset(), expected_end);
        assert_eq!(
            &text[doc.content_start_offset()..],
            "# Heading\nBody text.\n"
        );

        assert_eq!(doc.line_meta(0).kind, LineKind::FrontmatterDelimiter);
        assert_eq!(doc.line_meta(1).kind, LineKind::FrontmatterBody);
        assert_eq!(doc.line_meta(2).kind, LineKind::FrontmatterBody);
        assert_eq!(doc.line_meta(3).kind, LineKind::FrontmatterDelimiter);
        assert_eq!(
            doc.line_meta(4).kind,
            LineKind::AtxHeading {
                level: 1,
                marker_byte_len: 2
            }
        );

        // Standalone scanner agrees identically.
        assert_eq!(scan_frontmatter(text).as_ref(), Some(fm));
    }

    #[test]
    fn yaml_frontmatter_edge_cases() {
        // Closing `...` delimiter and CRLF.
        let crlf = "---\r\nkey: val\r\n...\r\nBody";
        let fm = scan_frontmatter(crlf).expect("CRLF frontmatter");
        assert_eq!(&crlf[fm.content_start_offset..], "Body");

        // Unclosed `---` is NOT frontmatter; pulldown-cmark treats it as horizontal rule.
        let unclosed = "---\nNot frontmatter\n";
        assert!(scan_frontmatter(unclosed).is_none());
        let doc = MarkdownDocument::parse(unclosed, 0);
        assert!(doc.frontmatter().is_none());
        assert_eq!(doc.line_meta(0).kind, LineKind::HorizontalRule);

        // Leading blank line prevents frontmatter detection.
        let leading_blank = "\n---\ntitle: Nope\n---\n";
        assert!(scan_frontmatter(leading_blank).is_none());
    }

    #[test]
    fn atx_and_setext_headings_with_outdent_and_closing_hashes() {
        let text = "# H1\n## H2 ##\n###### H6\n> # Quoted Heading\n\nSetext One\n==========\n";
        let buf = TextBuffer::from_str(text);
        let doc = MarkdownDocument::parse(text, 1);
        assert_run_invariants(&buf, &doc);

        assert_eq!(
            doc.line_meta(0).kind,
            LineKind::AtxHeading {
                level: 1,
                marker_byte_len: 2
            }
        );
        assert!(run_flags_at("# H1", doc.line_runs(0), "# ").contains(StyleFlags::HEADING_MARKER));
        assert!(run_flags_at("# H1", doc.line_runs(0), "H1").contains(StyleFlags::HEADING));

        // Closing `##` is dimmed as heading marker, not heading text.
        assert_eq!(
            doc.line_meta(1).kind,
            LineKind::AtxHeading {
                level: 2,
                marker_byte_len: 3
            }
        );
        let runs_h2 = doc.line_runs(1);
        assert!(
            runs_h2
                .last()
                .unwrap()
                .flags
                .contains(StyleFlags::HEADING_MARKER)
        );

        assert_eq!(
            doc.line_meta(2).kind,
            LineKind::AtxHeading {
                level: 6,
                marker_byte_len: 7
            }
        );

        // Heading inside blockquote does NOT outdent past `>`.
        assert_eq!(doc.line_meta(3).blockquote_depth, 1);
        assert_eq!(
            doc.line_meta(3).kind,
            LineKind::AtxHeading {
                level: 1,
                marker_byte_len: 0
            }
        );

        // Setext heading and underline.
        assert_eq!(doc.line_meta(5).kind, LineKind::SetextHeading { level: 1 });
        assert_eq!(doc.line_meta(6).kind, LineKind::SetextUnderline);
    }

    #[test]
    fn inline_formatting_nesting_and_utf8() {
        let text = "A *italic* **bold** ***both*** ~~struck~~ `code` **café 🌍**.\n";
        let buf = TextBuffer::from_str(text);
        let doc = MarkdownDocument::parse(text, 1);
        assert_run_invariants(&buf, &doc);

        let line = buf.line_text(0);
        let runs = doc.line_runs(0);

        assert!(run_flags_at(&line, runs, "italic").contains(StyleFlags::ITALIC));
        assert!(run_flags_at(&line, runs, "bold").contains(StyleFlags::BOLD));

        let both = run_flags_at(&line, runs, "both");
        assert!(both.contains(StyleFlags::BOLD | StyleFlags::ITALIC));

        assert!(run_flags_at(&line, runs, "struck").contains(StyleFlags::STRIKETHROUGH));
        assert!(run_flags_at(&line, runs, "code").contains(StyleFlags::INLINE_CODE));
        assert!(run_flags_at(&line, runs, "café 🌍").contains(StyleFlags::BOLD));

        // Ensure both opening and closing `***` syntax markers are flagged as SYNTAX_MARKER.
        let star_pos = line.find("***both***").unwrap();
        let open_runs: Vec<_> = runs
            .iter()
            .filter(|r| r.end > star_pos && r.start < star_pos + 3)
            .collect();
        assert!(!open_runs.is_empty());
        assert!(
            open_runs
                .iter()
                .all(|r| r.flags.contains(StyleFlags::SYNTAX_MARKER))
        );

        let close_pos = star_pos + "***both".len();
        let close_runs: Vec<_> = runs
            .iter()
            .filter(|r| r.end > close_pos && r.start < close_pos + 3)
            .collect();
        assert!(!close_runs.is_empty());
        assert!(
            close_runs
                .iter()
                .all(|r| r.flags.contains(StyleFlags::SYNTAX_MARKER))
        );
    }

    #[test]
    fn links_images_lists_tasks_blockquotes_code_and_tables() {
        let text = "\
See [*bold* link](https://example.com) and <https://rust-lang.org>.

> First quote
>> Nested quote

- [ ] Todo item
- [x] Done item
1. Ordered item

```rust
let x = 42;
```

---

| Name | Score |
| :--- | ----: |
| **Ada** | `100` |
";
        let buf = TextBuffer::from_str(text);
        let doc = MarkdownDocument::parse(text, 1);
        assert_run_invariants(&buf, &doc);

        // Link text & URL.
        let l0 = buf.line_text(0);
        let r0 = doc.line_runs(0);
        assert!(run_flags_at(&l0, r0, "bold").contains(StyleFlags::LINK_TEXT | StyleFlags::ITALIC));
        assert!(run_flags_at(&l0, r0, "https://example.com").contains(StyleFlags::LINK_URL));
        assert!(run_flags_at(&l0, r0, "https://rust-lang.org").contains(StyleFlags::LINK_URL));

        // Blockquote depths.
        assert_eq!(doc.line_meta(2).blockquote_depth, 1);
        assert_eq!(doc.line_meta(3).blockquote_depth, 2);

        // Lists & task checkboxes.
        assert!(
            run_flags_at(&buf.line_text(5), doc.line_runs(5), "-")
                .contains(StyleFlags::LIST_MARKER)
        );
        assert!(
            run_flags_at(&buf.line_text(6), doc.line_runs(6), "x")
                .contains(StyleFlags::LIST_MARKER | StyleFlags::TASK_CHECKED)
        );
        assert!(
            run_flags_at(&buf.line_text(7), doc.line_runs(7), "1.")
                .contains(StyleFlags::LIST_MARKER)
        );

        // Fenced code block.
        assert_eq!(doc.line_meta(9).kind, LineKind::CodeFence);
        assert_eq!(doc.line_meta(10).kind, LineKind::CodeBlockBody);
        assert_eq!(doc.line_meta(11).kind, LineKind::CodeFence);

        // Horizontal rule.
        assert_eq!(doc.line_meta(13).kind, LineKind::HorizontalRule);

        // GFM table.
        assert_eq!(doc.line_meta(15).kind, LineKind::TableHeader);
        assert_eq!(doc.line_meta(16).kind, LineKind::TableDelimiter);
        assert_eq!(doc.line_meta(17).kind, LineKind::TableRow);
        assert!(
            run_flags_at(&buf.line_text(15), doc.line_runs(15), "Name").contains(StyleFlags::BOLD)
        );
        assert!(
            run_flags_at(&buf.line_text(17), doc.line_runs(17), "Ada").contains(StyleFlags::BOLD)
        );
        assert!(
            run_flags_at(&buf.line_text(17), doc.line_runs(17), "100")
                .contains(StyleFlags::INLINE_CODE)
        );
    }

    #[test]
    fn markdown_cache_reparses_only_when_revision_advances() {
        let mut buf = TextBuffer::from_str("# Title\n\nHello *world*.\n");
        let mut cache = MarkdownCache::new();
        assert!(cache.sync(&buf));
        assert!(!cache.sync(&buf));

        let fp_heading_before = cache.document().line_meta(0).fingerprint;
        let fp_body_before = cache.document().line_meta(2).fingerprint;

        buf.set_cursor(buf.len_bytes());
        buf.insert_at_selection("More **text**.");
        assert!(cache.sync(&buf));
        assert!(!cache.sync(&buf));

        assert_eq!(cache.document().line_meta(0).fingerprint, fp_heading_before);
        assert_eq!(cache.document().line_meta(2).fingerprint, fp_body_before);
    }

    #[test]
    fn focus_dimming_paragraph_and_sentence_modes() {
        let text = "# Title\n\nDr. Smith checked v1.2.3 today. Is it fast? \"Yes!\" he said.\n\n1. First item. Second sentence.\n";
        let mut buf = TextBuffer::from_str(text);
        let doc = MarkdownDocument::parse(text, 0);

        // Off returns None.
        assert_eq!(active_focus_range(&buf, &doc, FocusDimmingMode::Off), None);

        // Cursor on heading -> heading line only.
        buf.set_cursor(2);
        let h_range = active_focus_range(&buf, &doc, FocusDimmingMode::Paragraph).unwrap();
        assert_eq!(buf.slice_bytes(h_range), "# Title");

        // Cursor in first sentence of paragraph 2 (contains "Dr." and "v1.2.3"!).
        let dr_pos = text.find("Smith").unwrap();
        buf.set_cursor(dr_pos);
        let para_range = active_focus_range(&buf, &doc, FocusDimmingMode::Paragraph).unwrap();
        assert_eq!(
            buf.slice_bytes(para_range),
            "Dr. Smith checked v1.2.3 today. Is it fast? \"Yes!\" he said."
        );
        let sent1 = active_focus_range(&buf, &doc, FocusDimmingMode::Sentence).unwrap();
        assert_eq!(buf.slice_bytes(sent1), "Dr. Smith checked v1.2.3 today.");

        // Cursor in second sentence.
        let fast_pos = text.find("fast").unwrap();
        buf.set_cursor(fast_pos);
        let sent2 = active_focus_range(&buf, &doc, FocusDimmingMode::Sentence).unwrap();
        assert_eq!(buf.slice_bytes(sent2), "Is it fast?");

        // Cursor in ordered list item (`1.` must not split the sentence).
        let item_pos = text.find("First item").unwrap();
        buf.set_cursor(item_pos);
        let list_sent = active_focus_range(&buf, &doc, FocusDimmingMode::Sentence).unwrap();
        assert_eq!(buf.slice_bytes(list_sent), "1. First item.");

        // Selection across two sentences highlights both.
        let s_start = text.find("today").unwrap();
        let s_end = text.find("fast").unwrap();
        buf.set_selection(Selection::new(s_start, s_end));
        let span = active_focus_range(&buf, &doc, FocusDimmingMode::Sentence).unwrap();
        assert_eq!(
            buf.slice_bytes(span),
            "Dr. Smith checked v1.2.3 today. Is it fast?"
        );
    }

    #[test]
    fn sentence_focus_stays_highlighted_on_trailing_space_while_typing() {
        // Typing an unterminated sentence with a trailing space must keep the sentence focused.
        for (text, expected) in [
            ("Hello world ", "Hello world"),
            ("Hello world   ", "Hello world"),
            ("First sentence. Second word ", "Second word"),
            ("Dr. ", "Dr."),
            ("1. ", "1."),
            ("Check v1.2.3 ", "Check v1.2.3"),
            ("# Heading ", "# Heading"),
        ] {
            let mut buf = TextBuffer::from_str(text);
            buf.set_cursor(text.len());
            let doc = MarkdownDocument::parse(text, 0);
            let range = active_focus_range(&buf, &doc, FocusDimmingMode::Sentence).unwrap();
            assert_eq!(
                buf.slice_bytes(range),
                expected,
                "failed for unterminated sentence: {text:?}"
            );
        }

        // Once a sentence is terminated and followed by a space, cursor is ready for a new sentence.
        for text in [
            "Hello world. ",
            "Hello world! ",
            "Hello world? ",
            "\"Yes!\" ",
            "First. Second. ",
        ] {
            let mut buf = TextBuffer::from_str(text);
            buf.set_cursor(text.len());
            let doc = MarkdownDocument::parse(text, 0);
            let range = active_focus_range(&buf, &doc, FocusDimmingMode::Sentence).unwrap();
            assert!(
                range.is_empty(),
                "expected empty focus range after terminated sentence {text:?}, got {:?}",
                buf.slice_bytes(range)
            );
        }
    }

    #[test]
    fn fifty_thousand_word_markdown_parses_fast_with_valid_runs() {
        let text = generate_synthetic_markdown(50_000);
        let buf = TextBuffer::from_str(&text);

        let start = Instant::now();
        let doc = MarkdownDocument::parse(&text, 1);
        let elapsed = start.elapsed();

        assert!(doc.frontmatter().is_some());
        assert_run_invariants(&buf, &doc);
        assert!(
            elapsed.as_millis() < 500,
            "50k-word Markdown parse took {} ms (expected well under 500 ms even in debug builds)",
            elapsed.as_millis()
        );
    }

    #[test]
    fn markdown_cache_reparses_when_switching_buffers_at_same_revision() {
        let welcome = TextBuffer::from_str("---\ntitle: Welcome\n---\n\n- [x] Task item\n");
        let note = TextBuffer::from_str(
            "# My Long Vault Note Title\n\nPlain prose sentence without any list markers.\n",
        );
        assert_eq!(welcome.revision(), 0);
        assert_eq!(note.revision(), 0);
        assert_ne!(welcome.doc_id(), note.doc_id());

        let mut cache = MarkdownCache::new();
        assert!(cache.sync(&welcome));
        assert_eq!(
            cache.document().line_meta(0).kind,
            LineKind::FrontmatterDelimiter
        );

        // Switching to a different buffer with the same revision (0) MUST reparse.
        assert!(cache.sync(&note));
        assert!(matches!(
            cache.document().line_meta(0).kind,
            LineKind::AtxHeading { level: 1, .. }
        ));
        assert_run_invariants(&note, cache.document());
        // Prose line must have zero stale LIST_MARKER flags.
        assert!(
            cache
                .document()
                .line_runs(2)
                .iter()
                .all(|r| !r.flags.contains(StyleFlags::LIST_MARKER))
        );
    }

    #[test]
    fn active_reveal_whole_block_tables_frontmatter_and_visual_lines() {
        let text = "\
---
title: Notes
author: Ada
---

# Heading

```rust
let x = 1;
```

| Col A | Col B |
| :--- | ---: |
| 1 | 2 |

Final line.
";
        let mut buf = TextBuffer::from_str(text);
        let doc = MarkdownDocument::parse(text, 1);

        // Cursor on heading (line 5): only line 5 is raw; frontmatter & table stay rendered.
        buf.set_cursor(buf.line_to_byte(5));
        let rev = ActiveReveal::compute(&buf, &doc, None);
        assert!(rev.is_line_raw(5));
        assert!(!rev.is_line_raw(0));
        assert!(!rev.is_line_raw(11));

        // Cursor inside frontmatter (line 1): entire frontmatter 0..4 is raw.
        buf.set_cursor(buf.line_to_byte(1));
        let rev_fm = ActiveReveal::compute(&buf, &doc, None);
        for l in 0..4 {
            assert!(rev_fm.is_line_raw(l), "frontmatter line {l} should be raw");
        }
        assert!(!rev_fm.is_line_raw(5));

        // Cursor on code fence (line 7): ONLY line 7 is raw (line-by-line for code blocks).
        buf.set_cursor(buf.line_to_byte(7));
        let rev_cb = ActiveReveal::compute(&buf, &doc, None);
        assert!(rev_cb.is_line_raw(7));
        assert!(!rev_cb.is_line_raw(8));
        assert!(!rev_cb.is_line_raw(9));

        // Cursor on table body row (line 13): entire table 11..14 is raw.
        buf.set_cursor(buf.line_to_byte(13));
        let rev_tbl = ActiveReveal::compute(&buf, &doc, None);
        for l in 11..14 {
            assert!(rev_tbl.is_line_raw(l), "table line {l} should be raw");
        }
        assert!(!rev_tbl.is_line_raw(15));

        // Visual selection spanning heading (line 5) into table header (line 11) reveals 5..=11 AND whole table 11..14!
        let vis_start = buf.line_to_byte(5);
        let vis_end = buf.line_to_byte(11) + 4;
        buf.set_cursor(vis_end);
        let rev_vis = ActiveReveal::compute(&buf, &doc, Some(vis_start..vis_end));
        for l in 5..=13 {
            assert!(
                rev_vis.is_line_raw(l),
                "line {l} should be revealed under Visual"
            );
        }
        assert!(!rev_vis.is_line_raw(0));
    }

    #[test]
    fn rendered_line_projection_inline_lists_checkboxes_links_and_offsets() {
        let text = "\
---
title: Hello World
tag: rust
---
# Heading ##
Hello **café** *world* ~~old~~ `code` and [Rust](https://rust-lang.org) plus <https://gpui.rs>!
> Quoted **text**
- Item one
  * Nested item
- [ ] Todo task
- [x] Done task
```rust
fn main() {}
```
---
";
        let buf = TextBuffer::from_str(text);
        let doc = MarkdownDocument::parse(text, 1);

        // Frontmatter summary & collapse.
        assert_eq!(
            project_rendered_line(&buf.line_text(0), 0, &doc),
            RenderedLineContent::FrontmatterCollapsed {
                summary: "YAML · Hello World (+1)".to_string()
            }
        );
        assert_eq!(
            project_rendered_line(&buf.line_text(1), 1, &doc),
            RenderedLineContent::Collapsed
        );

        // Heading hides `# ` and ` ##`.
        let RenderedLineContent::Text { display_text, .. } =
            project_rendered_line(&buf.line_text(4), 4, &doc)
        else {
            panic!("expected heading text");
        };
        assert_eq!(display_text, "Heading");

        // Inline line hides markers, keeps autolink, maps links & UTF-8 offsets accurately.
        let l5 = buf.line_text(5);
        let RenderedLineContent::Text {
            display_text,
            segments,
            links,
            ..
        } = project_rendered_line(&l5, 5, &doc)
        else {
            panic!("expected prose text");
        };
        assert_eq!(
            display_text,
            "Hello café world old code and Rust plus https://gpui.rs!"
        );
        assert_eq!(links.len(), 2);
        assert_eq!(&display_text[links[0].display_range.clone()], "Rust");
        assert_eq!(links[0].url, "https://rust-lang.org");
        assert_eq!(
            &display_text[links[1].display_range.clone()],
            "https://gpui.rs"
        );
        assert_eq!(links[1].url, "https://gpui.rs");

        // Bidirectional mapping around multi-byte UTF-8 "café".
        let raw_cafe_start = l5.find("café").unwrap();
        let raw_cafe_end = raw_cafe_start + "café".len();
        let disp_cafe =
            map_raw_range_to_display(&segments, raw_cafe_start, raw_cafe_end, display_text.len())
                .unwrap();
        assert_eq!(&display_text[disp_cafe.clone()], "café");
        assert_eq!(
            map_display_to_raw(&segments, disp_cafe.start, l5.len()),
            raw_cafe_start
        );

        // Blockquote strips `> ` and preserves depth.
        let RenderedLineContent::Text {
            display_text,
            blockquote_depth,
            ..
        } = project_rendered_line(&buf.line_text(6), 6, &doc)
        else {
            panic!("expected blockquote text");
        };
        assert_eq!(blockquote_depth, 1);
        assert_eq!(display_text, "Quoted text");

        // Bullets: depth 0 -> •, depth 1 -> ◦.
        let RenderedLineContent::Text { display_text, .. } =
            project_rendered_line(&buf.line_text(7), 7, &doc)
        else {
            panic!("expected bullet");
        };
        assert_eq!(display_text, "• Item one");
        let RenderedLineContent::Text { display_text, .. } =
            project_rendered_line(&buf.line_text(8), 8, &doc)
        else {
            panic!("expected nested bullet");
        };
        assert_eq!(display_text, "  ◦ Nested item");

        // Task checkboxes.
        let RenderedLineContent::Text {
            display_text,
            checkbox,
            ..
        } = project_rendered_line(&buf.line_text(9), 9, &doc)
        else {
            panic!("expected unchecked task");
        };
        assert_eq!(display_text, "Todo task");
        let cb0 = checkbox.expect("unchecked checkbox");
        assert!(!cb0.checked);
        assert_eq!(&text[cb0.doc_check_byte..cb0.doc_check_byte + 1], " ");

        let RenderedLineContent::Text {
            display_text,
            checkbox,
            ..
        } = project_rendered_line(&buf.line_text(10), 10, &doc)
        else {
            panic!("expected checked task");
        };
        assert_eq!(display_text, "Done task");
        let cb1 = checkbox.expect("checked checkbox");
        assert!(cb1.checked);
        assert_eq!(&text[cb1.doc_check_byte..cb1.doc_check_byte + 1], "x");

        // Code block opening & closing fences.
        assert_eq!(
            project_rendered_line(&buf.line_text(11), 11, &doc),
            RenderedLineContent::CodeFenceOpen {
                language: Some("rust".to_string())
            }
        );
        assert_eq!(
            project_rendered_line(&buf.line_text(13), 13, &doc),
            RenderedLineContent::CodeFenceClose
        );

        // Horizontal rule.
        assert_eq!(
            project_rendered_line(&buf.line_text(14), 14, &doc),
            RenderedLineContent::HorizontalRule
        );
    }

    /// Rendered display text of line `line_idx` of `md` (panics if the line is not prose).
    fn rendered_display(md: &str, line_idx: usize) -> String {
        let buf = TextBuffer::from_str(md);
        let doc = MarkdownDocument::parse(md, 1);
        match project_rendered_line(&buf.line_text(line_idx), line_idx, &doc) {
            RenderedLineContent::Text { display_text, .. } => display_text,
            other => panic!("expected Text for line {line_idx}, got {other:?}"),
        }
    }

    #[test]
    fn single_backtick_inline_code_hides_markers_and_styles_content() {
        let md = "Use `code` here.\n";
        assert_eq!(rendered_display(md, 0), "Use code here.");

        let buf = TextBuffer::from_str(md);
        let doc = MarkdownDocument::parse(md, 1);
        let line = buf.line_text(0);
        let runs = doc.line_runs(0);
        // Both single-backtick delimiters are syntax markers; the content is inline code.
        let flags_at = |idx: usize| {
            runs.iter()
                .find(|r| r.start <= idx && idx < r.end)
                .map(|r| r.flags)
                .expect("byte covered by a run")
        };
        let open = line.find('`').unwrap();
        let close = open + "`code".len();
        assert_eq!(&line[close..close + 1], "`");
        assert!(flags_at(open).contains(StyleFlags::SYNTAX_MARKER));
        assert!(flags_at(open).contains(StyleFlags::INLINE_CODE));
        assert!(flags_at(close).contains(StyleFlags::SYNTAX_MARKER));
        assert!(flags_at(open + 1).contains(StyleFlags::INLINE_CODE));
        assert!(!flags_at(open + 1).contains(StyleFlags::SYNTAX_MARKER));
    }

    #[test]
    fn inline_code_padding_spaces_are_hidden_but_content_is_kept() {
        // CommonMark strips one padding space per side when the span is not all spaces.
        assert_eq!(rendered_display("``   `tick` ``\n", 0), "  `tick`");
        assert_eq!(rendered_display("` a `\n", 0), "a");
        assert_eq!(rendered_display("`` `tick` ``\n", 0), "`tick`");
        assert_eq!(rendered_display("` ` and `x`\n", 0), "  and x");
    }

    #[test]
    fn inline_code_content_keeps_mapping_after_padding_is_hidden() {
        let md = "A `` `x` `` B\n";
        let buf = TextBuffer::from_str(md);
        let doc = MarkdownDocument::parse(md, 1);
        let RenderedLineContent::Text {
            display_text,
            segments,
            ..
        } = project_rendered_line(&buf.line_text(0), 0, &doc)
        else {
            panic!("expected prose");
        };
        assert_eq!(display_text, "A `x` B");
        let raw = md.find("`x`").unwrap();
        let disp = map_raw_range_to_display(&segments, raw, raw + 3, display_text.len()).unwrap();
        assert_eq!(&display_text[disp], "`x`");
    }

    #[test]
    fn character_references_decode_in_prose_but_not_in_code_or_escapes() {
        let md = "&amp; &copy; &#65; &#x42; &nbsp;x &unknownname; \\&amp; `&amp;`\n";
        let text = rendered_display(md, 0);
        assert_eq!(text, "& © A B \u{a0}x &unknownname; &amp; &amp;");

        // Display mapping for a decoded reference points back to its raw `&copy;`.
        let buf = TextBuffer::from_str(md);
        let doc = MarkdownDocument::parse(md, 1);
        let RenderedLineContent::Text {
            display_text,
            segments,
            ..
        } = project_rendered_line(&buf.line_text(0), 0, &doc)
        else {
            panic!("expected prose");
        };
        let raw_start = md.find("&copy;").unwrap();
        let disp = map_raw_range_to_display(
            &segments,
            raw_start,
            raw_start + "&copy;".len(),
            display_text.len(),
        )
        .unwrap();
        assert_eq!(&display_text[disp.clone()], "©");
        assert_eq!(
            map_display_to_raw(&segments, disp.start, md.len()),
            raw_start
        );

        // Table cells decode prose references (including alongside `\|`) but keep code spans literal.
        let table = "| Q | R | S |\n| --- | --- | --- |\n| &copy; | `&amp;` | a \\| b &amp; c |\n";
        let doc = MarkdownDocument::parse(table, 1);
        let row = &doc.tables()[0].rows[1];
        assert_eq!(row.cells[0].display_text, "©");
        assert_eq!(row.cells[1].display_text, "&amp;");
        assert_eq!(row.cells[2].display_text, "a | b & c");

        // Whitespace, Unicode, zero numeric references, and raw-newline safety.
        assert_eq!(
            rendered_display("a&#32;b &#0; &#x1F600; a&Tab;b a&#10;b\n", 0),
            "a b \u{FFFD} 😀 a\tb a&#10;b"
        );

        // Autolinks do not decode character references per CommonMark §6.5.
        assert_eq!(
            rendered_display("<https://example.com/?a=1&copy;>\n", 0),
            "https://example.com/?a=1&copy;"
        );
    }

    #[test]
    fn hard_line_break_markers_are_hidden_in_rendered_mode() {
        let md =
            "backslash\\\nnext\n\ntrailing  \nspaces\n\n> quoted\\\n> next\n\ncrlf\\\r\nline\n";
        assert_eq!(rendered_display(md, 0), "backslash");
        assert_eq!(rendered_display(md, 1), "next");
        assert_eq!(rendered_display(md, 3), "trailing");
        assert_eq!(rendered_display(md, 4), "spaces");
        assert_eq!(rendered_display(md, 6), "quoted");
        assert_eq!(rendered_display(md, 7), "next");
        assert_eq!(rendered_display(md, 9), "crlf");
        assert_eq!(rendered_display(md, 10), "line");

        // Escaped backslash at end of line is literal text, not a hard break.
        assert_eq!(rendered_display("end\\\\\n", 0), "end\\");
    }

    #[test]
    fn link_reference_definitions_collapse_in_rendered_mode() {
        let md = "See [docs][ref].\n\n[ref]: https://example.com \"Docs\"\n";
        let buf = TextBuffer::from_str(md);
        let doc = MarkdownDocument::parse(md, 1);
        assert_eq!(
            project_rendered_line(&buf.line_text(2), 2, &doc),
            RenderedLineContent::Collapsed
        );
        // The reference still resolves for the link in prose.
        let RenderedLineContent::Text { links, .. } =
            project_rendered_line(&buf.line_text(0), 0, &doc)
        else {
            panic!("expected prose");
        };
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://example.com");
    }

    #[test]
    fn gfm_table_block_parses_alignments_cells_escaped_pipes_and_links() {
        let text = "\
| Feature | Status | Score |
| :--- | :---: | ---: |
| **Bold** & `a\\|b` | [Link](https://example.com) | 10 \\| 20 |
";
        let doc = MarkdownDocument::parse(text, 1);
        assert_eq!(doc.tables().len(), 1);
        let tbl = doc.table_at_line(0).expect("table at header");
        assert_eq!(tbl.line_range, 0..3);
        assert_eq!(
            tbl.alignments,
            vec![
                TableAlignment::Left,
                TableAlignment::Center,
                TableAlignment::Right
            ]
        );
        assert_eq!(tbl.rows.len(), 2);
        assert!(tbl.rows[0].is_header);
        assert_eq!(tbl.rows[0].cells[0].display_text, "Feature");
        assert_eq!(tbl.rows[0].cells[1].display_text, "Status");
        assert_eq!(tbl.rows[0].cells[2].display_text, "Score");

        assert!(!tbl.rows[1].is_header);
        assert_eq!(tbl.rows[1].cells[0].display_text, "Bold & a|b");
        assert_eq!(tbl.rows[1].cells[1].display_text, "Link");
        assert_eq!(tbl.rows[1].cells[1].links.len(), 1);
        assert_eq!(tbl.rows[1].cells[1].links[0].url, "https://example.com");
        assert_eq!(tbl.rows[1].cells[2].display_text, "10 | 20");

        // Non-anchor table lines collapse in rendered mode.
        assert_eq!(
            project_rendered_line("| :--- | :---: | ---: |", 1, &doc),
            RenderedLineContent::Collapsed
        );
        assert_eq!(
            project_rendered_line(
                "| **Bold** & `a|b` | [Link](https://example.com) | 10 \\| 20 |",
                2,
                &doc
            ),
            RenderedLineContent::Collapsed
        );
    }

    #[test]
    fn url_safety_validation() {
        assert!(is_safe_open_url("https://example.com/path?a=1"));
        assert!(is_safe_open_url("http://localhost:8080"));
        assert!(is_safe_open_url("mailto:ada@example.com"));
        assert!(!is_safe_open_url("javascript:alert(1)"));
        assert!(!is_safe_open_url("file:///etc/passwd"));
        assert!(!is_safe_open_url("https://example.com\nfoo"));
        assert!(!is_safe_open_url(""));
    }

    #[test]
    fn find_task_checkbox_in_line_handles_lists_quotes_and_excludes_links() {
        assert_eq!(
            find_task_checkbox_in_line("- [ ] Buy milk"),
            Some((2..5, false))
        );
        assert_eq!(find_task_checkbox_in_line("- [x] Done"), Some((2..5, true)));
        assert_eq!(
            find_task_checkbox_in_line("- [X] Upper"),
            Some((2..5, true))
        );
        assert_eq!(
            find_task_checkbox_in_line("  * [ ] Indented"),
            Some((4..7, false))
        );
        assert_eq!(find_task_checkbox_in_line("+ [x] Plus"), Some((2..5, true)));
        assert_eq!(
            find_task_checkbox_in_line("1. [ ] Ordered"),
            Some((3..6, false))
        );
        assert_eq!(
            find_task_checkbox_in_line("12) [x] Paren"),
            Some((4..7, true))
        );
        assert_eq!(
            find_task_checkbox_in_line("> - [ ] Quoted"),
            Some((4..7, false))
        );
        assert_eq!(find_task_checkbox_in_line("- [ ]"), Some((2..5, false)));

        // Non-checkboxes must return None.
        assert_eq!(
            find_task_checkbox_in_line("- [x](https://example.com)"),
            None
        );
        assert_eq!(find_task_checkbox_in_line("- [] Empty"), None);
        assert_eq!(find_task_checkbox_in_line("- [ab] Invalid"), None);
        assert_eq!(find_task_checkbox_in_line("[ ] Not a list item"), None);
        assert_eq!(find_task_checkbox_in_line("Plain prose"), None);
    }

    #[test]
    fn extended_markdown_callouts_footnotes_math_highlights_scripts_wikilinks_images_and_html() {
        let md = "\
> [!TIP] Custom Tip
> Helpful detail inside callout.

Inline ==highlight==, H~2~O, x^2^, <kbd>Cmd+E</kbd>, <u>under</u>, <!-- hidden -->, and \\*escaped\\*.

Visit https://example.com or [[Notes/Draft|My Draft]] and see footnote[^1].

$E = mc^2$ and $\\alpha + \\beta \\leq \\infty$.

$$
\\sum_{i=1}^{n} x_i
$$

Term
: Definition body

![Canvas Preview](assets/preview.png)

[ref]: https://rust-lang.org \"Rust\"

[^1]: Footnote explanation.
";
        let buf = TextBuffer::from_str(md);
        let doc = MarkdownDocument::parse(md, 1);
        assert_run_invariants(&buf, &doc);

        // 1. GFM Alert / Callout
        let callout = doc.callout_at_line(0).expect("callout at line 0");
        assert_eq!(callout.kind, CalloutKind::Tip);
        assert_eq!(callout.title, "Custom Tip");
        assert_eq!(
            doc.line_meta(0).kind,
            LineKind::CalloutHeader {
                kind: CalloutKind::Tip
            }
        );
        match project_rendered_line(&buf.line_text(0), 0, &doc) {
            RenderedLineContent::CalloutHeader { kind, title, .. } => {
                assert_eq!(kind, CalloutKind::Tip);
                assert_eq!(title, "Custom Tip");
            }
            other => panic!("expected CalloutHeader, got {other:?}"),
        }

        // 2. Highlight, Subscript, Superscript, <kbd>, <u>, HTML comment, backslash escape
        let l3 = buf.line_text(3);
        let r3 = doc.line_runs(3);
        assert!(run_flags_at(&l3, r3, "highlight").contains(StyleFlags::HIGHLIGHT));
        assert!(
            run_flags_at(&l3, r3, "2").contains(StyleFlags::SUBSCRIPT),
            "l3={l3:?}, r3={r3:?}"
        );
        assert!(run_flags_at(&l3, r3, "Cmd+E").contains(StyleFlags::KBD));
        assert!(run_flags_at(&l3, r3, "under").contains(StyleFlags::UNDERLINE));
        match project_rendered_line(&l3, 3, &doc) {
            RenderedLineContent::Text { display_text, .. } => {
                assert!(display_text.contains("highlight"));
                assert!(display_text.contains("H₂O"));
                assert!(display_text.contains("x²"));
                assert!(display_text.contains("Cmd+E"));
                assert!(!display_text.contains("hidden"));
                assert!(display_text.contains("*escaped*"));
                assert!(!display_text.contains("\\*"));
            }
            other => panic!("expected Text, got {other:?}"),
        }

        // 3. Bare URL, WikiLink with alias, Footnote reference
        let l5 = buf.line_text(5);
        let links5 = doc.links_on_line(5);
        assert!(
            links5
                .iter()
                .any(|l| l.kind == LinkKind::Url && l.url == "https://example.com")
        );
        assert!(
            links5
                .iter()
                .any(|l| l.kind == LinkKind::WikiLink && l.url == "Notes/Draft")
        );
        assert!(
            links5
                .iter()
                .any(|l| l.kind == LinkKind::Footnote && l.url == "1")
        );
        match project_rendered_line(&l5, 5, &doc) {
            RenderedLineContent::Text { display_text, .. } => {
                assert!(display_text.contains("My Draft"));
                assert!(!display_text.contains("Notes/Draft|"));
                assert!(display_text.contains("footnote¹"));
            }
            other => panic!("expected Text, got {other:?}"),
        }

        // 4. Inline & Display Math
        let l7 = buf.line_text(7);
        match project_rendered_line(&l7, 7, &doc) {
            RenderedLineContent::Text { display_text, .. } => {
                assert!(display_text.contains("E = mc²"));
                assert!(display_text.contains("α + β ≤ ∞"));
            }
            other => panic!("expected Text, got {other:?}"),
        }
        assert_eq!(doc.line_meta(9).kind, LineKind::MathFence);
        assert_eq!(doc.line_meta(10).kind, LineKind::MathBlockBody);
        assert_eq!(doc.line_meta(11).kind, LineKind::MathFence);
        assert_eq!(
            project_rendered_line(&buf.line_text(9), 9, &doc),
            RenderedLineContent::MathFenceOpen
        );
        assert_eq!(
            project_rendered_line(&buf.line_text(11), 11, &doc),
            RenderedLineContent::MathFenceClose
        );

        // 5. Definition list
        assert_eq!(doc.line_meta(13).kind, LineKind::DefinitionTerm);
        assert_eq!(doc.line_meta(14).kind, LineKind::DefinitionDesc);

        // 6. Standalone Image
        assert_eq!(doc.line_meta(16).kind, LineKind::StandaloneImage);
        match project_rendered_line(&buf.line_text(16), 16, &doc) {
            RenderedLineContent::ImageBlock { alt, url } => {
                assert_eq!(alt, "Canvas Preview");
                assert_eq!(url, "assets/preview.png");
            }
            other => panic!("expected ImageBlock, got {other:?}"),
        }

        // 7. Reference link definition & Footnote definition
        assert_eq!(doc.line_meta(18).kind, LineKind::LinkReferenceDef);
        assert_eq!(doc.line_meta(20).kind, LineKind::FootnoteDefinition);
        let fdef = doc.footnote_def("1").expect("footnote def 1");
        assert_eq!(fdef.line_idx, 20);
    }
}
