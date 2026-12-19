//! Token-driven theming system for CC Writer.
//!
//! Every UI surface, border, text run, cursor, Markdown syntax category,
//! Harper diagnostic underline, and comment highlight is driven by [`Theme`].
//! Built-in default: One Dark. Persisted and exported as TOML.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ThemeError {
    #[error("I/O error accessing theme file: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse theme TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("failed to serialize theme TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// An RGBA color stored as 8-bit channels and serialized as `#RRGGBB` or `#RRGGBBAA` in TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl RgbaColor {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 0xff }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Pack as `0xRRGGBBAA` for GPUI `rgba(...)`.
    pub const fn as_u32_rgba(self) -> u32 {
        ((self.r as u32) << 24) | ((self.g as u32) << 16) | ((self.b as u32) << 8) | (self.a as u32)
    }

    /// Parse `#RRGGBB` or `#RRGGBBAA` hex string.
    pub fn from_hex(hex: &str) -> Result<Self, String> {
        let s = hex.strip_prefix('#').unwrap_or(hex);
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).map_err(|e| e.to_string())?;
                let g = u8::from_str_radix(&s[2..4], 16).map_err(|e| e.to_string())?;
                let b = u8::from_str_radix(&s[4..6], 16).map_err(|e| e.to_string())?;
                Ok(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).map_err(|e| e.to_string())?;
                let g = u8::from_str_radix(&s[2..4], 16).map_err(|e| e.to_string())?;
                let b = u8::from_str_radix(&s[4..6], 16).map_err(|e| e.to_string())?;
                let a = u8::from_str_radix(&s[6..8], 16).map_err(|e| e.to_string())?;
                Ok(Self::rgba(r, g, b, a))
            }
            _ => Err(format!(
                "expected #RRGGBB or #RRGGBBAA hex color, got '{hex}'"
            )),
        }
    }

    pub fn to_hex(self) -> String {
        if self.a == 0xff {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
}

impl fmt::Display for RgbaColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl Serialize for RgbaColor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for RgbaColor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_hex(&s).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    pub name: String,
    pub surfaces: SurfaceTokens,
    pub borders: BorderTokens,
    pub text: TextTokens,
    pub cursor: CursorTokens,
    pub markdown: MarkdownTokens,
    pub proof: ProofTokens,
    pub comments: CommentTokens,
    pub status: StatusTokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceTokens {
    pub canvas: RgbaColor,
    pub pane: RgbaColor,
    pub modal: RgbaColor,
    pub overlay: RgbaColor,
    pub hover: RgbaColor,
    pub active: RgbaColor,
    pub selection: RgbaColor,
    pub code_block: RgbaColor,
    pub inline_code: RgbaColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BorderTokens {
    pub subtle: RgbaColor,
    pub default: RgbaColor,
    pub focused: RgbaColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextTokens {
    pub primary: RgbaColor,
    pub secondary: RgbaColor,
    pub muted: RgbaColor,
    pub dimmed_focus: RgbaColor,
    pub accent: RgbaColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorTokens {
    pub normal: RgbaColor,
    pub insert: RgbaColor,
    pub visual: RgbaColor,
    pub replace: RgbaColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownTokens {
    pub heading: RgbaColor,
    pub heading_marker: RgbaColor,
    pub syntax_marker: RgbaColor,
    pub bold: RgbaColor,
    pub italic: RgbaColor,
    pub strikethrough: RgbaColor,
    pub code: RgbaColor,
    pub blockquote_text: RgbaColor,
    pub blockquote_bar: RgbaColor,
    pub link_text: RgbaColor,
    pub link_url: RgbaColor,
    pub list_marker: RgbaColor,
    pub horizontal_rule: RgbaColor,
    pub table_border: RgbaColor,
    pub frontmatter: RgbaColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProofTokens {
    pub spelling: RgbaColor,
    pub grammar: RgbaColor,
    pub style: RgbaColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentTokens {
    pub anchor_highlight: RgbaColor,
    pub active_anchor: RgbaColor,
    pub resolved: RgbaColor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusTokens {
    pub accent: RgbaColor,
    pub success: RgbaColor,
    pub warning: RgbaColor,
    pub error: RgbaColor,
}

/// High-level semantic category for grouping tokens in the Theme Studio editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeTokenCategory {
    Surfaces,
    Borders,
    Text,
    Cursor,
    Markdown,
    Proof,
    Comments,
    Status,
}

impl ThemeTokenCategory {
    pub const ALL: [Self; 8] = [
        Self::Surfaces,
        Self::Borders,
        Self::Text,
        Self::Cursor,
        Self::Markdown,
        Self::Proof,
        Self::Comments,
        Self::Status,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Surfaces => "Surfaces",
            Self::Borders => "Borders",
            Self::Text => "Text",
            Self::Cursor => "Cursor",
            Self::Markdown => "Markdown",
            Self::Proof => "Proof",
            Self::Comments => "Comments",
            Self::Status => "Status",
        }
    }
}

/// Complete enumeration of every semantic color token in [`Theme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeTokenId {
    // Surfaces
    SurfaceCanvas,
    SurfacePane,
    SurfaceModal,
    SurfaceOverlay,
    SurfaceHover,
    SurfaceActive,
    SurfaceSelection,
    SurfaceCodeBlock,
    SurfaceInlineCode,
    // Borders
    BorderSubtle,
    BorderDefault,
    BorderFocused,
    // Text
    TextPrimary,
    TextSecondary,
    TextMuted,
    TextDimmedFocus,
    TextAccent,
    // Cursor
    CursorNormal,
    CursorInsert,
    CursorVisual,
    CursorReplace,
    // Markdown
    MdHeading,
    MdHeadingMarker,
    MdSyntaxMarker,
    MdBold,
    MdItalic,
    MdStrikethrough,
    MdCode,
    MdBlockquoteText,
    MdBlockquoteBar,
    MdLinkText,
    MdLinkUrl,
    MdListMarker,
    MdHorizontalRule,
    MdTableBorder,
    MdFrontmatter,
    // Proof
    ProofSpelling,
    ProofGrammar,
    ProofStyle,
    // Comments
    CommentAnchorHighlight,
    CommentActiveAnchor,
    CommentResolved,
    // Status
    StatusAccent,
    StatusSuccess,
    StatusWarning,
    StatusError,
}

impl ThemeTokenId {
    pub const ALL: [Self; 46] = [
        Self::SurfaceCanvas,
        Self::SurfacePane,
        Self::SurfaceModal,
        Self::SurfaceOverlay,
        Self::SurfaceHover,
        Self::SurfaceActive,
        Self::SurfaceSelection,
        Self::SurfaceCodeBlock,
        Self::SurfaceInlineCode,
        Self::BorderSubtle,
        Self::BorderDefault,
        Self::BorderFocused,
        Self::TextPrimary,
        Self::TextSecondary,
        Self::TextMuted,
        Self::TextDimmedFocus,
        Self::TextAccent,
        Self::CursorNormal,
        Self::CursorInsert,
        Self::CursorVisual,
        Self::CursorReplace,
        Self::MdHeading,
        Self::MdHeadingMarker,
        Self::MdSyntaxMarker,
        Self::MdBold,
        Self::MdItalic,
        Self::MdStrikethrough,
        Self::MdCode,
        Self::MdBlockquoteText,
        Self::MdBlockquoteBar,
        Self::MdLinkText,
        Self::MdLinkUrl,
        Self::MdListMarker,
        Self::MdHorizontalRule,
        Self::MdTableBorder,
        Self::MdFrontmatter,
        Self::ProofSpelling,
        Self::ProofGrammar,
        Self::ProofStyle,
        Self::CommentAnchorHighlight,
        Self::CommentActiveAnchor,
        Self::CommentResolved,
        Self::StatusAccent,
        Self::StatusSuccess,
        Self::StatusWarning,
        Self::StatusError,
    ];

    pub const fn category(self) -> ThemeTokenCategory {
        match self {
            Self::SurfaceCanvas
            | Self::SurfacePane
            | Self::SurfaceModal
            | Self::SurfaceOverlay
            | Self::SurfaceHover
            | Self::SurfaceActive
            | Self::SurfaceSelection
            | Self::SurfaceCodeBlock
            | Self::SurfaceInlineCode => ThemeTokenCategory::Surfaces,
            Self::BorderSubtle | Self::BorderDefault | Self::BorderFocused => {
                ThemeTokenCategory::Borders
            }
            Self::TextPrimary
            | Self::TextSecondary
            | Self::TextMuted
            | Self::TextDimmedFocus
            | Self::TextAccent => ThemeTokenCategory::Text,
            Self::CursorNormal | Self::CursorInsert | Self::CursorVisual | Self::CursorReplace => {
                ThemeTokenCategory::Cursor
            }
            Self::MdHeading
            | Self::MdHeadingMarker
            | Self::MdSyntaxMarker
            | Self::MdBold
            | Self::MdItalic
            | Self::MdStrikethrough
            | Self::MdCode
            | Self::MdBlockquoteText
            | Self::MdBlockquoteBar
            | Self::MdLinkText
            | Self::MdLinkUrl
            | Self::MdListMarker
            | Self::MdHorizontalRule
            | Self::MdTableBorder
            | Self::MdFrontmatter => ThemeTokenCategory::Markdown,
            Self::ProofSpelling | Self::ProofGrammar | Self::ProofStyle => {
                ThemeTokenCategory::Proof
            }
            Self::CommentAnchorHighlight | Self::CommentActiveAnchor | Self::CommentResolved => {
                ThemeTokenCategory::Comments
            }
            Self::StatusAccent | Self::StatusSuccess | Self::StatusWarning | Self::StatusError => {
                ThemeTokenCategory::Status
            }
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::SurfaceCanvas => "surfaces.canvas",
            Self::SurfacePane => "surfaces.pane",
            Self::SurfaceModal => "surfaces.modal",
            Self::SurfaceOverlay => "surfaces.overlay",
            Self::SurfaceHover => "surfaces.hover",
            Self::SurfaceActive => "surfaces.active",
            Self::SurfaceSelection => "surfaces.selection",
            Self::SurfaceCodeBlock => "surfaces.code_block",
            Self::SurfaceInlineCode => "surfaces.inline_code",
            Self::BorderSubtle => "borders.subtle",
            Self::BorderDefault => "borders.default",
            Self::BorderFocused => "borders.focused",
            Self::TextPrimary => "text.primary",
            Self::TextSecondary => "text.secondary",
            Self::TextMuted => "text.muted",
            Self::TextDimmedFocus => "text.dimmed_focus",
            Self::TextAccent => "text.accent",
            Self::CursorNormal => "cursor.normal",
            Self::CursorInsert => "cursor.insert",
            Self::CursorVisual => "cursor.visual",
            Self::CursorReplace => "cursor.replace",
            Self::MdHeading => "markdown.heading",
            Self::MdHeadingMarker => "markdown.heading_marker",
            Self::MdSyntaxMarker => "markdown.syntax_marker",
            Self::MdBold => "markdown.bold",
            Self::MdItalic => "markdown.italic",
            Self::MdStrikethrough => "markdown.strikethrough",
            Self::MdCode => "markdown.code",
            Self::MdBlockquoteText => "markdown.blockquote_text",
            Self::MdBlockquoteBar => "markdown.blockquote_bar",
            Self::MdLinkText => "markdown.link_text",
            Self::MdLinkUrl => "markdown.link_url",
            Self::MdListMarker => "markdown.list_marker",
            Self::MdHorizontalRule => "markdown.horizontal_rule",
            Self::MdTableBorder => "markdown.table_border",
            Self::MdFrontmatter => "markdown.frontmatter",
            Self::ProofSpelling => "proof.spelling",
            Self::ProofGrammar => "proof.grammar",
            Self::ProofStyle => "proof.style",
            Self::CommentAnchorHighlight => "comments.anchor_highlight",
            Self::CommentActiveAnchor => "comments.active_anchor",
            Self::CommentResolved => "comments.resolved",
            Self::StatusAccent => "status.accent",
            Self::StatusSuccess => "status.success",
            Self::StatusWarning => "status.warning",
            Self::StatusError => "status.error",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::SurfaceCanvas => "Canvas",
            Self::SurfacePane => "Side Pane",
            Self::SurfaceModal => "Modal",
            Self::SurfaceOverlay => "Overlay",
            Self::SurfaceHover => "Hover",
            Self::SurfaceActive => "Active Item",
            Self::SurfaceSelection => "Selection",
            Self::SurfaceCodeBlock => "Code Block",
            Self::SurfaceInlineCode => "Inline Code",
            Self::BorderSubtle => "Subtle Border",
            Self::BorderDefault => "Default Border",
            Self::BorderFocused => "Focused Border",
            Self::TextPrimary => "Primary Text",
            Self::TextSecondary => "Secondary Text",
            Self::TextMuted => "Muted Text",
            Self::TextDimmedFocus => "Dimmed Focus",
            Self::TextAccent => "Accent Text",
            Self::CursorNormal => "Normal Cursor",
            Self::CursorInsert => "Insert Cursor",
            Self::CursorVisual => "Visual Cursor",
            Self::CursorReplace => "Replace Cursor",
            Self::MdHeading => "Heading",
            Self::MdHeadingMarker => "Heading # Marker",
            Self::MdSyntaxMarker => "Syntax Marker",
            Self::MdBold => "Bold",
            Self::MdItalic => "Italic",
            Self::MdStrikethrough => "Strikethrough",
            Self::MdCode => "Code Text",
            Self::MdBlockquoteText => "Blockquote Text",
            Self::MdBlockquoteBar => "Blockquote Bar",
            Self::MdLinkText => "Link Text",
            Self::MdLinkUrl => "Link URL",
            Self::MdListMarker => "List Marker",
            Self::MdHorizontalRule => "Horizontal Rule",
            Self::MdTableBorder => "Table Border",
            Self::MdFrontmatter => "YAML Frontmatter",
            Self::ProofSpelling => "Spelling Underline",
            Self::ProofGrammar => "Grammar Underline",
            Self::ProofStyle => "Style Underline",
            Self::CommentAnchorHighlight => "Comment Highlight",
            Self::CommentActiveAnchor => "Active Comment",
            Self::CommentResolved => "Resolved Comment",
            Self::StatusAccent => "Accent Status",
            Self::StatusSuccess => "Success",
            Self::StatusWarning => "Warning",
            Self::StatusError => "Error",
        }
    }

    pub fn tokens_in_category(category: ThemeTokenCategory) -> Vec<Self> {
        Self::ALL
            .iter()
            .copied()
            .filter(|id| id.category() == category)
            .collect()
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::one_dark()
    }
}

impl Theme {
    /// Built-in default One Dark theme.
    pub fn one_dark() -> Self {
        Self {
            name: "One Dark".to_string(),
            surfaces: SurfaceTokens {
                canvas: RgbaColor::rgb(0x28, 0x2c, 0x34),
                pane: RgbaColor::rgb(0x21, 0x25, 0x2b),
                modal: RgbaColor::rgb(0x21, 0x25, 0x2b),
                overlay: RgbaColor::rgb(0x2c, 0x31, 0x3a),
                hover: RgbaColor::rgb(0x2c, 0x31, 0x3a),
                active: RgbaColor::rgb(0x35, 0x3b, 0x45),
                selection: RgbaColor::rgba(0x3e, 0x44, 0x51, 0xcc),
                code_block: RgbaColor::rgb(0x21, 0x25, 0x2b),
                inline_code: RgbaColor::rgb(0x2f, 0x34, 0x3f),
            },
            borders: BorderTokens {
                subtle: RgbaColor::rgb(0x2f, 0x34, 0x3e),
                default: RgbaColor::rgb(0x3b, 0x40, 0x48),
                focused: RgbaColor::rgb(0x52, 0x8b, 0xff),
            },
            text: TextTokens {
                primary: RgbaColor::rgb(0xab, 0xb2, 0xbf),
                secondary: RgbaColor::rgb(0x82, 0x89, 0x97),
                muted: RgbaColor::rgb(0x5c, 0x63, 0x70),
                dimmed_focus: RgbaColor::rgb(0x4b, 0x52, 0x63),
                accent: RgbaColor::rgb(0x61, 0xaf, 0xef),
            },
            cursor: CursorTokens {
                normal: RgbaColor::rgb(0x52, 0x8b, 0xff),
                insert: RgbaColor::rgb(0x52, 0x8b, 0xff),
                visual: RgbaColor::rgb(0xc6, 0x78, 0xdd),
                replace: RgbaColor::rgb(0xe0, 0x6c, 0x75),
            },
            markdown: MarkdownTokens {
                heading: RgbaColor::rgb(0xe5, 0xc0, 0x7b),
                heading_marker: RgbaColor::rgb(0x5c, 0x63, 0x70),
                syntax_marker: RgbaColor::rgb(0x5c, 0x63, 0x70),
                bold: RgbaColor::rgb(0xd1, 0x9a, 0x66),
                italic: RgbaColor::rgb(0xc6, 0x78, 0xdd),
                strikethrough: RgbaColor::rgb(0x5c, 0x63, 0x70),
                code: RgbaColor::rgb(0x98, 0xc3, 0x79),
                blockquote_text: RgbaColor::rgb(0x82, 0x89, 0x97),
                blockquote_bar: RgbaColor::rgb(0x4b, 0x52, 0x63),
                link_text: RgbaColor::rgb(0x61, 0xaf, 0xef),
                link_url: RgbaColor::rgb(0x56, 0xb6, 0xc2),
                list_marker: RgbaColor::rgb(0xe0, 0x6c, 0x75),
                horizontal_rule: RgbaColor::rgb(0x3b, 0x40, 0x48),
                table_border: RgbaColor::rgb(0x3b, 0x40, 0x48),
                frontmatter: RgbaColor::rgb(0x5c, 0x63, 0x70),
            },
            proof: ProofTokens {
                spelling: RgbaColor::rgb(0xe0, 0x6c, 0x75),
                grammar: RgbaColor::rgb(0xe5, 0xc0, 0x7b),
                style: RgbaColor::rgb(0x61, 0xaf, 0xef),
            },
            comments: CommentTokens {
                anchor_highlight: RgbaColor::rgba(0xe5, 0xc0, 0x7b, 0x2e),
                active_anchor: RgbaColor::rgba(0xe5, 0xc0, 0x7b, 0x55),
                resolved: RgbaColor::rgba(0x5c, 0x63, 0x70, 0x33),
            },
            status: StatusTokens {
                accent: RgbaColor::rgb(0x52, 0x8b, 0xff),
                success: RgbaColor::rgb(0x98, 0xc3, 0x79),
                warning: RgbaColor::rgb(0xe5, 0xc0, 0x7b),
                error: RgbaColor::rgb(0xe0, 0x6c, 0x75),
            },
        }
    }

    /// Built-in One Light theme (high-contrast daylight counterpart to One Dark).
    pub fn one_light() -> Self {
        Self {
            name: "One Light".to_string(),
            surfaces: SurfaceTokens {
                canvas: RgbaColor::rgb(0xfa, 0xfa, 0xfa),
                pane: RgbaColor::rgb(0xf0, 0xf0, 0xf1),
                modal: RgbaColor::rgb(0xf5, 0xf5, 0xf6),
                overlay: RgbaColor::rgb(0xea, 0xea, 0xec),
                hover: RgbaColor::rgb(0xe5, 0xe5, 0xe8),
                active: RgbaColor::rgb(0xdc, 0xdd, 0xe1),
                selection: RgbaColor::rgba(0x40, 0x78, 0xf2, 0x38),
                code_block: RgbaColor::rgb(0xf0, 0xf0, 0xf1),
                inline_code: RgbaColor::rgb(0xe8, 0xe8, 0xeb),
            },
            borders: BorderTokens {
                subtle: RgbaColor::rgb(0xe2, 0xe2, 0xe5),
                default: RgbaColor::rgb(0xcd, 0xce, 0xd4),
                focused: RgbaColor::rgb(0x40, 0x78, 0xf2),
            },
            text: TextTokens {
                primary: RgbaColor::rgb(0x38, 0x3a, 0x42),
                secondary: RgbaColor::rgb(0x69, 0x6c, 0x77),
                muted: RgbaColor::rgb(0x9d, 0x9f, 0xa7),
                dimmed_focus: RgbaColor::rgb(0xb8, 0xba, 0xc2),
                accent: RgbaColor::rgb(0x40, 0x78, 0xf2),
            },
            cursor: CursorTokens {
                normal: RgbaColor::rgb(0x40, 0x78, 0xf2),
                insert: RgbaColor::rgb(0x40, 0x78, 0xf2),
                visual: RgbaColor::rgb(0xa6, 0x26, 0xa4),
                replace: RgbaColor::rgb(0xe4, 0x56, 0x49),
            },
            markdown: MarkdownTokens {
                heading: RgbaColor::rgb(0xc1, 0x84, 0x01),
                heading_marker: RgbaColor::rgb(0xa0, 0xa1, 0xa7),
                syntax_marker: RgbaColor::rgb(0xa0, 0xa1, 0xa7),
                bold: RgbaColor::rgb(0x98, 0x68, 0x01),
                italic: RgbaColor::rgb(0xa6, 0x26, 0xa4),
                strikethrough: RgbaColor::rgb(0x9d, 0x9f, 0xa7),
                code: RgbaColor::rgb(0x50, 0xa1, 0x4f),
                blockquote_text: RgbaColor::rgb(0x69, 0x6c, 0x77),
                blockquote_bar: RgbaColor::rgb(0xcd, 0xce, 0xd4),
                link_text: RgbaColor::rgb(0x40, 0x78, 0xf2),
                link_url: RgbaColor::rgb(0x01, 0x84, 0xbc),
                list_marker: RgbaColor::rgb(0xe4, 0x56, 0x49),
                horizontal_rule: RgbaColor::rgb(0xd4, 0xd5, 0xda),
                table_border: RgbaColor::rgb(0xd4, 0xd5, 0xda),
                frontmatter: RgbaColor::rgb(0x9d, 0x9f, 0xa7),
            },
            proof: ProofTokens {
                spelling: RgbaColor::rgb(0xe4, 0x56, 0x49),
                grammar: RgbaColor::rgb(0xc1, 0x84, 0x01),
                style: RgbaColor::rgb(0x40, 0x78, 0xf2),
            },
            comments: CommentTokens {
                anchor_highlight: RgbaColor::rgba(0xc1, 0x84, 0x01, 0x26),
                active_anchor: RgbaColor::rgba(0xc1, 0x84, 0x01, 0x48),
                resolved: RgbaColor::rgba(0x9d, 0x9f, 0xa7, 0x2e),
            },
            status: StatusTokens {
                accent: RgbaColor::rgb(0x40, 0x78, 0xf2),
                success: RgbaColor::rgb(0x50, 0xa1, 0x4f),
                warning: RgbaColor::rgb(0xc1, 0x84, 0x01),
                error: RgbaColor::rgb(0xe4, 0x56, 0x49),
            },
        }
    }

    /// Built-in Bamboo theme based on `bamboo.nvim` (`vulgaris` / regular) and
    /// `zed-bamboo-theme` (`Bamboo Vulgaris`).
    pub fn bamboo() -> Self {
        Self {
            name: "Bamboo".to_string(),
            surfaces: SurfaceTokens {
                canvas: RgbaColor::rgb(0x25, 0x26, 0x23),
                pane: RgbaColor::rgb(0x1c, 0x1e, 0x1b),
                modal: RgbaColor::rgb(0x1c, 0x1e, 0x1b),
                overlay: RgbaColor::rgb(0x2f, 0x31, 0x2c),
                hover: RgbaColor::rgb(0x2f, 0x31, 0x2c),
                active: RgbaColor::rgb(0x38, 0x3b, 0x35),
                selection: RgbaColor::rgba(0x3a, 0x3d, 0x37, 0xe6),
                code_block: RgbaColor::rgb(0x1c, 0x1e, 0x1b),
                inline_code: RgbaColor::rgb(0x2f, 0x31, 0x2c),
            },
            borders: BorderTokens {
                subtle: RgbaColor::rgb(0x2f, 0x31, 0x2c),
                default: RgbaColor::rgb(0x38, 0x3b, 0x35),
                focused: RgbaColor::rgb(0x8f, 0xb5, 0x73),
            },
            text: TextTokens {
                primary: RgbaColor::rgb(0xf1, 0xe9, 0xd2),
                secondary: RgbaColor::rgb(0x83, 0x87, 0x81),
                muted: RgbaColor::rgb(0x5b, 0x5e, 0x5a),
                dimmed_focus: RgbaColor::rgb(0x48, 0x4b, 0x46),
                accent: RgbaColor::rgb(0xa1, 0xc1, 0x81),
            },
            cursor: CursorTokens {
                normal: RgbaColor::rgb(0x8f, 0xb5, 0x73),
                insert: RgbaColor::rgb(0x57, 0xa5, 0xe5),
                visual: RgbaColor::rgb(0xaa, 0xaa, 0xff),
                replace: RgbaColor::rgb(0xe7, 0x5a, 0x7c),
            },
            markdown: MarkdownTokens {
                heading: RgbaColor::rgb(0xff, 0x99, 0x66),
                heading_marker: RgbaColor::rgb(0x5b, 0x5e, 0x5a),
                syntax_marker: RgbaColor::rgb(0x5b, 0x5e, 0x5a),
                bold: RgbaColor::rgb(0xdb, 0xb6, 0x51),
                italic: RgbaColor::rgb(0x70, 0xc2, 0xbe),
                strikethrough: RgbaColor::rgb(0x5b, 0x5e, 0x5a),
                code: RgbaColor::rgb(0x8f, 0xb5, 0x73),
                blockquote_text: RgbaColor::rgb(0x83, 0x87, 0x81),
                blockquote_bar: RgbaColor::rgb(0x5b, 0x5e, 0x5a),
                link_text: RgbaColor::rgb(0x57, 0xa5, 0xe5),
                link_url: RgbaColor::rgb(0x70, 0xc2, 0xbe),
                list_marker: RgbaColor::rgb(0xf0, 0x80, 0x80),
                horizontal_rule: RgbaColor::rgb(0x38, 0x3b, 0x35),
                table_border: RgbaColor::rgb(0x38, 0x3b, 0x35),
                frontmatter: RgbaColor::rgb(0x5b, 0x5e, 0x5a),
            },
            proof: ProofTokens {
                spelling: RgbaColor::rgb(0xe7, 0x5a, 0x7c),
                grammar: RgbaColor::rgb(0xdb, 0xb6, 0x51),
                style: RgbaColor::rgb(0x57, 0xa5, 0xe5),
            },
            comments: CommentTokens {
                anchor_highlight: RgbaColor::rgba(0xe2, 0xc7, 0x92, 0x2e),
                active_anchor: RgbaColor::rgba(0xe2, 0xc7, 0x92, 0x55),
                resolved: RgbaColor::rgba(0x5b, 0x5e, 0x5a, 0x33),
            },
            status: StatusTokens {
                accent: RgbaColor::rgb(0x8f, 0xb5, 0x73),
                success: RgbaColor::rgb(0x8f, 0xb5, 0x73),
                warning: RgbaColor::rgb(0xdb, 0xb6, 0x51),
                error: RgbaColor::rgb(0xe7, 0x5a, 0x7c),
            },
        }
    }

    /// Built-in Gruvbox theme based on `gruvbox` dark mode with medium contrast
    /// (`bg0` `#282828`, `fg` `#ebdbb2`) and its bright accent palette.
    pub fn gruvbox() -> Self {
        Self {
            name: "Gruvbox".to_string(),
            surfaces: SurfaceTokens {
                canvas: RgbaColor::rgb(0x28, 0x28, 0x28),
                pane: RgbaColor::rgb(0x1d, 0x20, 0x21),
                modal: RgbaColor::rgb(0x1d, 0x20, 0x21),
                overlay: RgbaColor::rgb(0x32, 0x30, 0x2f),
                hover: RgbaColor::rgb(0x3c, 0x38, 0x36),
                active: RgbaColor::rgb(0x50, 0x49, 0x45),
                selection: RgbaColor::rgba(0x50, 0x49, 0x45, 0xcc),
                code_block: RgbaColor::rgb(0x1d, 0x20, 0x21),
                inline_code: RgbaColor::rgb(0x3c, 0x38, 0x36),
            },
            borders: BorderTokens {
                subtle: RgbaColor::rgb(0x3c, 0x38, 0x36),
                default: RgbaColor::rgb(0x50, 0x49, 0x45),
                focused: RgbaColor::rgb(0x83, 0xa5, 0x98),
            },
            text: TextTokens {
                primary: RgbaColor::rgb(0xeb, 0xdb, 0xb2),
                secondary: RgbaColor::rgb(0xbd, 0xae, 0x93),
                muted: RgbaColor::rgb(0x92, 0x83, 0x74),
                dimmed_focus: RgbaColor::rgb(0x66, 0x5c, 0x54),
                accent: RgbaColor::rgb(0x83, 0xa5, 0x98),
            },
            cursor: CursorTokens {
                normal: RgbaColor::rgb(0xfa, 0xbd, 0x2f),
                insert: RgbaColor::rgb(0x83, 0xa5, 0x98),
                visual: RgbaColor::rgb(0xd3, 0x86, 0x9b),
                replace: RgbaColor::rgb(0xfb, 0x49, 0x34),
            },
            markdown: MarkdownTokens {
                heading: RgbaColor::rgb(0xfe, 0x80, 0x19),
                heading_marker: RgbaColor::rgb(0x7c, 0x6f, 0x64),
                syntax_marker: RgbaColor::rgb(0x7c, 0x6f, 0x64),
                bold: RgbaColor::rgb(0xfa, 0xbd, 0x2f),
                italic: RgbaColor::rgb(0xd3, 0x86, 0x9b),
                strikethrough: RgbaColor::rgb(0x92, 0x83, 0x74),
                code: RgbaColor::rgb(0xb8, 0xbb, 0x26),
                blockquote_text: RgbaColor::rgb(0xbd, 0xae, 0x93),
                blockquote_bar: RgbaColor::rgb(0x66, 0x5c, 0x54),
                link_text: RgbaColor::rgb(0x83, 0xa5, 0x98),
                link_url: RgbaColor::rgb(0x8e, 0xc0, 0x7c),
                list_marker: RgbaColor::rgb(0xfb, 0x49, 0x34),
                horizontal_rule: RgbaColor::rgb(0x50, 0x49, 0x45),
                table_border: RgbaColor::rgb(0x50, 0x49, 0x45),
                frontmatter: RgbaColor::rgb(0x92, 0x83, 0x74),
            },
            proof: ProofTokens {
                spelling: RgbaColor::rgb(0xfb, 0x49, 0x34),
                grammar: RgbaColor::rgb(0xfa, 0xbd, 0x2f),
                style: RgbaColor::rgb(0x83, 0xa5, 0x98),
            },
            comments: CommentTokens {
                anchor_highlight: RgbaColor::rgba(0xfa, 0xbd, 0x2f, 0x2e),
                active_anchor: RgbaColor::rgba(0xfa, 0xbd, 0x2f, 0x55),
                resolved: RgbaColor::rgba(0x92, 0x83, 0x74, 0x33),
            },
            status: StatusTokens {
                accent: RgbaColor::rgb(0x83, 0xa5, 0x98),
                success: RgbaColor::rgb(0xb8, 0xbb, 0x26),
                warning: RgbaColor::rgb(0xfa, 0xbd, 0x2f),
                error: RgbaColor::rgb(0xfb, 0x49, 0x34),
            },
        }
    }

    pub fn builtin_by_name(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if trimmed.eq_ignore_ascii_case("One Dark") {
            Some(Self::one_dark())
        } else if trimmed.eq_ignore_ascii_case("One Light") {
            Some(Self::one_light())
        } else if trimmed.eq_ignore_ascii_case("Bamboo") {
            Some(Self::bamboo())
        } else if trimmed.eq_ignore_ascii_case("Gruvbox") {
            Some(Self::gruvbox())
        } else {
            None
        }
    }

    pub fn token(&self, id: ThemeTokenId) -> RgbaColor {
        match id {
            ThemeTokenId::SurfaceCanvas => self.surfaces.canvas,
            ThemeTokenId::SurfacePane => self.surfaces.pane,
            ThemeTokenId::SurfaceModal => self.surfaces.modal,
            ThemeTokenId::SurfaceOverlay => self.surfaces.overlay,
            ThemeTokenId::SurfaceHover => self.surfaces.hover,
            ThemeTokenId::SurfaceActive => self.surfaces.active,
            ThemeTokenId::SurfaceSelection => self.surfaces.selection,
            ThemeTokenId::SurfaceCodeBlock => self.surfaces.code_block,
            ThemeTokenId::SurfaceInlineCode => self.surfaces.inline_code,
            ThemeTokenId::BorderSubtle => self.borders.subtle,
            ThemeTokenId::BorderDefault => self.borders.default,
            ThemeTokenId::BorderFocused => self.borders.focused,
            ThemeTokenId::TextPrimary => self.text.primary,
            ThemeTokenId::TextSecondary => self.text.secondary,
            ThemeTokenId::TextMuted => self.text.muted,
            ThemeTokenId::TextDimmedFocus => self.text.dimmed_focus,
            ThemeTokenId::TextAccent => self.text.accent,
            ThemeTokenId::CursorNormal => self.cursor.normal,
            ThemeTokenId::CursorInsert => self.cursor.insert,
            ThemeTokenId::CursorVisual => self.cursor.visual,
            ThemeTokenId::CursorReplace => self.cursor.replace,
            ThemeTokenId::MdHeading => self.markdown.heading,
            ThemeTokenId::MdHeadingMarker => self.markdown.heading_marker,
            ThemeTokenId::MdSyntaxMarker => self.markdown.syntax_marker,
            ThemeTokenId::MdBold => self.markdown.bold,
            ThemeTokenId::MdItalic => self.markdown.italic,
            ThemeTokenId::MdStrikethrough => self.markdown.strikethrough,
            ThemeTokenId::MdCode => self.markdown.code,
            ThemeTokenId::MdBlockquoteText => self.markdown.blockquote_text,
            ThemeTokenId::MdBlockquoteBar => self.markdown.blockquote_bar,
            ThemeTokenId::MdLinkText => self.markdown.link_text,
            ThemeTokenId::MdLinkUrl => self.markdown.link_url,
            ThemeTokenId::MdListMarker => self.markdown.list_marker,
            ThemeTokenId::MdHorizontalRule => self.markdown.horizontal_rule,
            ThemeTokenId::MdTableBorder => self.markdown.table_border,
            ThemeTokenId::MdFrontmatter => self.markdown.frontmatter,
            ThemeTokenId::ProofSpelling => self.proof.spelling,
            ThemeTokenId::ProofGrammar => self.proof.grammar,
            ThemeTokenId::ProofStyle => self.proof.style,
            ThemeTokenId::CommentAnchorHighlight => self.comments.anchor_highlight,
            ThemeTokenId::CommentActiveAnchor => self.comments.active_anchor,
            ThemeTokenId::CommentResolved => self.comments.resolved,
            ThemeTokenId::StatusAccent => self.status.accent,
            ThemeTokenId::StatusSuccess => self.status.success,
            ThemeTokenId::StatusWarning => self.status.warning,
            ThemeTokenId::StatusError => self.status.error,
        }
    }

    pub fn set_token(&mut self, id: ThemeTokenId, color: RgbaColor) {
        match id {
            ThemeTokenId::SurfaceCanvas => self.surfaces.canvas = color,
            ThemeTokenId::SurfacePane => self.surfaces.pane = color,
            ThemeTokenId::SurfaceModal => self.surfaces.modal = color,
            ThemeTokenId::SurfaceOverlay => self.surfaces.overlay = color,
            ThemeTokenId::SurfaceHover => self.surfaces.hover = color,
            ThemeTokenId::SurfaceActive => self.surfaces.active = color,
            ThemeTokenId::SurfaceSelection => self.surfaces.selection = color,
            ThemeTokenId::SurfaceCodeBlock => self.surfaces.code_block = color,
            ThemeTokenId::SurfaceInlineCode => self.surfaces.inline_code = color,
            ThemeTokenId::BorderSubtle => self.borders.subtle = color,
            ThemeTokenId::BorderDefault => self.borders.default = color,
            ThemeTokenId::BorderFocused => self.borders.focused = color,
            ThemeTokenId::TextPrimary => self.text.primary = color,
            ThemeTokenId::TextSecondary => self.text.secondary = color,
            ThemeTokenId::TextMuted => self.text.muted = color,
            ThemeTokenId::TextDimmedFocus => self.text.dimmed_focus = color,
            ThemeTokenId::TextAccent => self.text.accent = color,
            ThemeTokenId::CursorNormal => self.cursor.normal = color,
            ThemeTokenId::CursorInsert => self.cursor.insert = color,
            ThemeTokenId::CursorVisual => self.cursor.visual = color,
            ThemeTokenId::CursorReplace => self.cursor.replace = color,
            ThemeTokenId::MdHeading => self.markdown.heading = color,
            ThemeTokenId::MdHeadingMarker => self.markdown.heading_marker = color,
            ThemeTokenId::MdSyntaxMarker => self.markdown.syntax_marker = color,
            ThemeTokenId::MdBold => self.markdown.bold = color,
            ThemeTokenId::MdItalic => self.markdown.italic = color,
            ThemeTokenId::MdStrikethrough => self.markdown.strikethrough = color,
            ThemeTokenId::MdCode => self.markdown.code = color,
            ThemeTokenId::MdBlockquoteText => self.markdown.blockquote_text = color,
            ThemeTokenId::MdBlockquoteBar => self.markdown.blockquote_bar = color,
            ThemeTokenId::MdLinkText => self.markdown.link_text = color,
            ThemeTokenId::MdLinkUrl => self.markdown.link_url = color,
            ThemeTokenId::MdListMarker => self.markdown.list_marker = color,
            ThemeTokenId::MdHorizontalRule => self.markdown.horizontal_rule = color,
            ThemeTokenId::MdTableBorder => self.markdown.table_border = color,
            ThemeTokenId::MdFrontmatter => self.markdown.frontmatter = color,
            ThemeTokenId::ProofSpelling => self.proof.spelling = color,
            ThemeTokenId::ProofGrammar => self.proof.grammar = color,
            ThemeTokenId::ProofStyle => self.proof.style = color,
            ThemeTokenId::CommentAnchorHighlight => self.comments.anchor_highlight = color,
            ThemeTokenId::CommentActiveAnchor => self.comments.active_anchor = color,
            ThemeTokenId::CommentResolved => self.comments.resolved = color,
            ThemeTokenId::StatusAccent => self.status.accent = color,
            ThemeTokenId::StatusSuccess => self.status.success = color,
            ThemeTokenId::StatusWarning => self.status.warning = color,
            ThemeTokenId::StatusError => self.status.error = color,
        }
    }

    pub fn is_builtin_name(name: &str) -> bool {
        Self::builtin_by_name(name).is_some()
    }

    pub fn theme_file_path(themes_dir: &Path, name: &str) -> PathBuf {
        themes_dir.join(format!("{}.toml", Self::slug_for_name(name)))
    }

    /// Find the on-disk `.toml` path for `name` (either by slug or by matching `theme.name`).
    pub fn find_theme_file(themes_dir: &Path, name: &str) -> Option<PathBuf> {
        let by_slug = Self::theme_file_path(themes_dir, name);
        if by_slug.exists() {
            return Some(by_slug);
        }
        if let Ok(entries) = fs::read_dir(themes_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("toml")
                    && let Ok(theme) = Self::load_from_path(&path)
                    && theme.name.eq_ignore_ascii_case(name.trim())
                {
                    return Some(path);
                }
            }
        }
        None
    }

    pub fn has_custom_file(themes_dir: &Path, name: &str) -> bool {
        Self::find_theme_file(themes_dir, name).is_some()
    }

    /// Generate a theme name that does not collide with any existing available theme.
    pub fn unique_name(themes_dir: &Path, base_name: &str) -> String {
        let existing = Self::list_available(themes_dir);
        let cleaned = base_name.trim();
        let seed = if cleaned.is_empty() {
            "Custom Theme"
        } else {
            cleaned
        };
        if !existing.iter().any(|n| n.eq_ignore_ascii_case(seed)) {
            return seed.to_string();
        }
        for idx in 2..=999 {
            let candidate = format!("{seed} {idx}");
            if !existing.iter().any(|n| n.eq_ignore_ascii_case(&candidate)) {
                return candidate;
            }
        }
        format!("{seed}-{}", uuid::Uuid::new_v4())
    }

    /// Persist this theme into `themes_dir` under its slugged `.toml` filename.
    pub fn save_to_dir(&self, themes_dir: &Path) -> Result<PathBuf, ThemeError> {
        let dest = Self::find_theme_file(themes_dir, &self.name)
            .unwrap_or_else(|| Self::theme_file_path(themes_dir, &self.name));
        self.save_to_path(&dest)?;
        Ok(dest)
    }

    /// Create a brand-new theme cloned from `base` with a unique name and persist it to `themes_dir`.
    pub fn create_in_dir(
        themes_dir: &Path,
        desired_name: &str,
        base: &Theme,
    ) -> Result<(Theme, PathBuf), ThemeError> {
        let mut theme = base.clone();
        theme.name = Self::unique_name(themes_dir, desired_name);
        let dest = Self::theme_file_path(themes_dir, &theme.name);
        theme.save_to_path(&dest)?;
        Ok((theme, dest))
    }

    /// Duplicate `source` into `themes_dir` with a non-colliding name.
    pub fn duplicate_in_dir(
        themes_dir: &Path,
        source: &Theme,
        desired_name: Option<&str>,
    ) -> Result<(Theme, PathBuf), ThemeError> {
        let seed = desired_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("{} Copy", source.name));
        Self::create_in_dir(themes_dir, &seed, source)
    }

    /// Import a `.toml` theme from `source_path`, validate it, assign a unique name if
    /// needed (so existing themes or built-in One Dark are never silently overwritten),
    /// and save a copy into `themes_dir`.
    pub fn import_from_path(
        themes_dir: &Path,
        source_path: &Path,
    ) -> Result<(Theme, PathBuf), ThemeError> {
        let mut loaded = Self::load_from_path(source_path)?;
        let base_name = if loaded.name.trim().is_empty() {
            source_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Imported Theme")
                .to_string()
        } else {
            loaded.name.trim().to_string()
        };
        loaded.name = Self::unique_name(themes_dir, &base_name);
        let dest = Self::theme_file_path(themes_dir, &loaded.name);
        loaded.save_to_path(&dest)?;
        Ok((loaded, dest))
    }

    /// Export this theme to an arbitrary `.toml` file path.
    pub fn export_to_path(&self, dest_path: &Path) -> Result<(), ThemeError> {
        self.save_to_path(dest_path)
    }

    /// Delete the on-disk `.toml` file for `name` from `themes_dir`.
    /// For built-in themes, this cleanly resets them back to factory defaults.
    pub fn delete_from_dir(themes_dir: &Path, name: &str) -> Result<bool, ThemeError> {
        let Some(path) = Self::find_theme_file(themes_dir, name) else {
            return Ok(false);
        };
        fs::remove_file(path)?;
        Ok(true)
    }

    pub fn to_toml_string(&self) -> Result<String, ThemeError> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn from_toml_str(input: &str) -> Result<Self, ThemeError> {
        Ok(toml::from_str(input)?)
    }

    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self, ThemeError> {
        let contents = fs::read_to_string(path)?;
        Self::from_toml_str(&contents)
    }

    pub fn save_to_path(&self, path: impl AsRef<Path>) -> Result<(), ThemeError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_toml_string()?)?;
        Ok(())
    }

    /// Convert a human-readable theme name into a clean filename slug.
    pub fn slug_for_name(name: &str) -> String {
        let mut slug = String::with_capacity(name.len());
        let mut last_dash = false;
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                last_dash = false;
            } else if !last_dash && !slug.is_empty() {
                slug.push('-');
                last_dash = true;
            }
        }
        let trimmed = slug.trim_end_matches('-');
        if trimmed.is_empty() {
            "custom-theme".to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// Load a theme by name from `themes_dir`, returning the built-in theme
    /// when a built-in name (`"One Dark"`, `"One Light"`, `"Bamboo"`, or
    /// `"Gruvbox"`) is requested and no custom override exists on disk.
    pub fn load_by_name(themes_dir: &Path, name: &str) -> Result<Self, ThemeError> {
        if let Some(found) = Self::find_theme_file(themes_dir, name) {
            return Self::load_from_path(&found);
        }
        if let Some(builtin) = Self::builtin_by_name(name) {
            return Ok(builtin);
        }
        Self::load_from_path(Self::theme_file_path(themes_dir, name))
    }

    /// List available theme names (always includes built-in `"One Dark"`,
    /// `"One Light"`, `"Bamboo"`, and `"Gruvbox"` plus any valid `.toml` themes inside `themes_dir`).
    pub fn list_available(themes_dir: &Path) -> Vec<String> {
        let mut names = vec![
            "One Dark".to_string(),
            "One Light".to_string(),
            "Bamboo".to_string(),
            "Gruvbox".to_string(),
        ];
        if let Ok(entries) = fs::read_dir(themes_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("toml")
                    && let Ok(theme) = Self::load_from_path(&path)
                    && !names.iter().any(|n| n.eq_ignore_ascii_case(&theme.name))
                {
                    names.push(theme.name);
                }
            }
        }
        names.sort_by_key(|n| n.to_ascii_lowercase());
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_dark_round_trips_through_toml() {
        let theme = Theme::one_dark();
        let serialized = theme.to_toml_string().expect("serialize theme");
        assert!(serialized.contains("canvas = \"#282c34\""));
        let parsed = Theme::from_toml_str(&serialized).expect("deserialize theme");
        assert_eq!(theme, parsed);
    }

    #[test]
    fn one_light_round_trips_and_contrasts_with_one_dark() {
        let dark = Theme::one_dark();
        let light = Theme::one_light();
        let serialized = light.to_toml_string().expect("serialize light theme");
        assert!(serialized.contains("canvas = \"#fafafa\""));
        let parsed = Theme::from_toml_str(&serialized).expect("deserialize light theme");
        assert_eq!(light, parsed);
        assert_ne!(dark.surfaces.canvas, light.surfaces.canvas);
        assert_ne!(dark.text.primary, light.text.primary);
        assert!(Theme::is_builtin_name("One Light"));
    }

    #[test]
    fn gruvbox_builtin_round_trips_and_resets_cleanly() {
        let gruvbox = Theme::gruvbox();
        let serialized = gruvbox.to_toml_string().expect("serialize gruvbox theme");
        let parsed = Theme::from_toml_str(&serialized).expect("deserialize gruvbox theme");
        assert_eq!(gruvbox, parsed);
        assert!(Theme::is_builtin_name("Gruvbox"));
        assert_eq!(Theme::builtin_by_name("gruvbox"), Some(gruvbox.clone()));
        assert_eq!(gruvbox.surfaces.canvas, RgbaColor::rgb(0x28, 0x28, 0x28));
        assert_eq!(gruvbox.text.primary, RgbaColor::rgb(0xeb, 0xdb, 0xb2));

        let dir = std::env::temp_dir().join(format!("ccw_gruvbox_test_{}", uuid::Uuid::new_v4()));
        let list = Theme::list_available(&dir);
        assert!(list.contains(&"Gruvbox".to_string()));
        assert_eq!(Theme::load_by_name(&dir, "Gruvbox").unwrap(), gruvbox);
    }

    #[test]
    fn bamboo_builtin_round_trips_and_resets_cleanly() {
        let bamboo = Theme::bamboo();
        let serialized = bamboo.to_toml_string().expect("serialize bamboo theme");
        assert!(serialized.contains("canvas = \"#252623\""));
        assert!(serialized.contains("primary = \"#f1e9d2\""));
        let parsed = Theme::from_toml_str(&serialized).expect("deserialize bamboo theme");
        assert_eq!(bamboo, parsed);
        assert!(Theme::is_builtin_name("Bamboo"));
        assert_eq!(Theme::builtin_by_name("bamboo"), Some(bamboo.clone()));

        let dir = std::env::temp_dir().join(format!("ccw_bamboo_test_{}", uuid::Uuid::new_v4()));
        let list = Theme::list_available(&dir);
        assert!(list.contains(&"Bamboo".to_string()));
        assert_eq!(Theme::load_by_name(&dir, "Bamboo").unwrap(), bamboo);

        let mut customized = bamboo.clone();
        customized.set_token(ThemeTokenId::MdHeading, RgbaColor::rgb(0xaa, 0xaa, 0xff));
        customized.save_to_dir(&dir).unwrap();
        assert!(Theme::has_custom_file(&dir, "Bamboo"));
        assert_eq!(Theme::load_by_name(&dir, "Bamboo").unwrap(), customized);

        assert!(Theme::delete_from_dir(&dir, "Bamboo").unwrap());
        assert!(!Theme::has_custom_file(&dir, "Bamboo"));
        assert_eq!(Theme::load_by_name(&dir, "Bamboo").unwrap(), bamboo);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hex_color_parses_rgb_and_rgba() {
        assert_eq!(
            RgbaColor::from_hex("#282c34").unwrap(),
            RgbaColor::rgb(0x28, 0x2c, 0x34)
        );
        assert_eq!(
            RgbaColor::from_hex("#e5c07b55").unwrap(),
            RgbaColor::rgba(0xe5, 0xc0, 0x7b, 0x55)
        );
        assert_eq!(
            RgbaColor::rgba(0x28, 0x2c, 0x34, 0xff).as_u32_rgba(),
            0x282c_34ff
        );
        assert!(RgbaColor::from_hex("#123").is_err());
    }

    #[test]
    fn theme_slug_and_directory_discovery() {
        assert_eq!(Theme::slug_for_name("One Dark"), "one-dark");
        assert_eq!(
            Theme::slug_for_name("Solarized (Light)!"),
            "solarized-light"
        );

        let dir = std::env::temp_dir().join(format!("ccw_theme_test_{}", uuid::Uuid::new_v4()));
        let mut custom = Theme::one_dark();
        custom.name = "Paper Light".to_string();
        custom.surfaces.canvas = RgbaColor::rgb(0xfa, 0xfa, 0xf8);
        let save_path = dir.join(format!("{}.toml", Theme::slug_for_name(&custom.name)));
        custom.save_to_path(&save_path).unwrap();

        let loaded = Theme::load_by_name(&dir, "Paper Light").unwrap();
        assert_eq!(loaded, custom);
        let list = Theme::list_available(&dir);
        assert!(list.contains(&"One Dark".to_string()));
        assert!(list.contains(&"Paper Light".to_string()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_semantic_token_id_reads_and_writes_cleanly() {
        let mut theme = Theme::one_dark();
        for (idx, id) in ThemeTokenId::ALL.iter().copied().enumerate() {
            let color = RgbaColor::rgba(
                ((idx * 5) % 256) as u8,
                ((idx * 11 + 3) % 256) as u8,
                ((idx * 17 + 7) % 256) as u8,
                if idx % 3 == 0 { 0x80 } else { 0xff },
            );
            theme.set_token(id, color);
            assert_eq!(theme.token(id), color, "token mismatch for {}", id.key());
            assert!(!id.label().is_empty());
            assert!(!id.key().is_empty());
        }
        // Round-trip mutated theme through TOML to ensure every token serializes.
        let toml_str = theme.to_toml_string().unwrap();
        let parsed = Theme::from_toml_str(&toml_str).unwrap();
        assert_eq!(theme, parsed);
    }

    #[test]
    fn theme_studio_create_duplicate_export_import_and_reset_workflows() {
        let root = std::env::temp_dir().join(format!("ccw_studio_test_{}", uuid::Uuid::new_v4()));
        let themes_dir = root.join("themes");
        let export_path = root.join("exported-paper.toml");

        // Create a new theme starting from One Dark.
        let (mut created, created_path) =
            Theme::create_in_dir(&themes_dir, "Paper Light", &Theme::one_dark()).unwrap();
        assert_eq!(created.name, "Paper Light");
        assert!(created_path.exists());
        created.set_token(
            ThemeTokenId::SurfaceCanvas,
            RgbaColor::rgb(0xfa, 0xfa, 0xf8),
        );
        created.save_to_dir(&themes_dir).unwrap();
        assert_eq!(
            Theme::load_by_name(&themes_dir, "Paper Light")
                .unwrap()
                .token(ThemeTokenId::SurfaceCanvas),
            RgbaColor::rgb(0xfa, 0xfa, 0xf8)
        );

        // Duplicate gets a unique non-colliding name.
        let (dup, dup_path) = Theme::duplicate_in_dir(&themes_dir, &created, None).unwrap();
        assert_eq!(dup.name, "Paper Light Copy");
        assert!(dup_path.exists());

        // Export and re-import generates a clean non-colliding name and preserves tokens.
        created.export_to_path(&export_path).unwrap();
        let (imported, imported_path) = Theme::import_from_path(&themes_dir, &export_path).unwrap();
        assert_eq!(imported.name, "Paper Light 2");
        assert!(imported_path.exists());
        assert_eq!(
            imported.token(ThemeTokenId::SurfaceCanvas),
            RgbaColor::rgb(0xfa, 0xfa, 0xf8)
        );

        // Customize One Dark on disk, then reset it via delete_from_dir.
        let mut custom_od = Theme::one_dark();
        custom_od.set_token(ThemeTokenId::TextAccent, RgbaColor::rgb(0xff, 0x00, 0xaa));
        custom_od.save_to_dir(&themes_dir).unwrap();
        assert!(Theme::has_custom_file(&themes_dir, "One Dark"));
        assert_eq!(
            Theme::load_by_name(&themes_dir, "One Dark")
                .unwrap()
                .token(ThemeTokenId::TextAccent),
            RgbaColor::rgb(0xff, 0x00, 0xaa)
        );
        assert!(Theme::delete_from_dir(&themes_dir, "One Dark").unwrap());
        assert!(!Theme::has_custom_file(&themes_dir, "One Dark"));
        assert_eq!(
            Theme::load_by_name(&themes_dir, "One Dark").unwrap(),
            Theme::one_dark()
        );

        let _ = fs::remove_dir_all(&root);
    }
}
