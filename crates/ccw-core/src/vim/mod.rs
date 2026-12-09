//! Pure Rust daily-driver Vim modal state machine for CC Writer.
//!
//! Zero GPUI dependency: operates directly on [`TextBuffer`] and communicates
//! host-side actions (scrolling, clipboard writes, Ex app commands, transient
//! status messages, proofing hooks) through [`VimEffect`].

pub mod ex;
pub mod motions;
pub mod operators;
pub mod registers;
pub mod search;

pub use ex::{ExCommand, ExCompletionContext, ExSuggestion, parse_ex_command, suggest_ex_commands};
pub use motions::{LogicalMotionLayout, Motion, MotionLayout, MotionOutcome};
pub use operators::{Operator, VisualBlockRect};
pub use registers::{RegisterContent, RegisterKind, RegisterStore};
pub use search::{ConfirmSubstituteState, SearchDirection, SearchState};

use crate::buffer::{Selection, TextBuffer};
use crate::vim::motions::{
    CharSearchKind, LastCharSearch, byte_offset_to_char_col, clamp_normal_cursor,
    first_non_blank_on_line, line_char_col_to_byte, motion_byte_range, resolve_motion,
};
use crate::vim::operators::{
    apply_operator, apply_visual_block_operator, join_lines, put_register, replace_chars_inline,
    replace_visual_block, replicate_visual_block_insert,
};
use crate::vim::registers::is_valid_register;
use crate::vim::search::{
    execute_substitute_immediate, resolve_line_range, word_under_cursor_pattern,
};
use crate::vim::text_objects::{TextObject, TextObjectScope, resolve_text_object};
use std::ops::Range;

pub mod text_objects;

/// Visual selection flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualKind {
    Char,
    Line,
    Block,
}

/// Active Vim mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VimMode {
    #[default]
    Normal,
    Insert,
    Visual(VisualKind),
    Replace,
    CommandLine,
    Search(SearchDirection),
    ConfirmSubstitute,
}

impl VimMode {
    pub fn banner_label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "-- INSERT --",
            Self::Visual(VisualKind::Char) => "-- VISUAL --",
            Self::Visual(VisualKind::Line) => "-- VISUAL LINE --",
            Self::Visual(VisualKind::Block) => "-- VISUAL BLOCK --",
            Self::Replace => "-- REPLACE --",
            Self::CommandLine => "COMMAND",
            Self::Search(_) => "SEARCH",
            Self::ConfirmSubstitute => "CONFIRM",
        }
    }
}

/// Cursor shape rendered by the GPUI canvas for the current Vim state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    /// Solid character-cell block (Normal, Visual, CommandLine, Search).
    Block,
    /// Thin vertical bar (Insert).
    Bar,
    /// Horizontal underline (Replace).
    Underline,
    /// Half-height bottom block (Operator-Pending).
    HalfBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Char(char),
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
}

/// Platform-agnostic keystroke fed into [`VimEngine::handle_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInput {
    pub code: KeyCode,
    pub modifiers: Modifiers,
}

impl KeyInput {
    pub const fn new(code: KeyCode, modifiers: Modifiers) -> Self {
        Self { code, modifiers }
    }

    pub const fn char(ch: char) -> Self {
        Self {
            code: KeyCode::Char(ch),
            modifiers: Modifiers {
                ctrl: false,
                shift: false,
                alt: false,
                meta: false,
            },
        }
    }

    pub const fn ctrl(ch: char) -> Self {
        Self {
            code: KeyCode::Char(ch),
            modifiers: Modifiers {
                ctrl: true,
                shift: false,
                alt: false,
                meta: false,
            },
        }
    }

    pub const fn alt_char(ch: char) -> Self {
        Self {
            code: KeyCode::Char(ch),
            modifiers: Modifiers {
                ctrl: false,
                shift: false,
                alt: true,
                meta: false,
            },
        }
    }

    pub const fn alt_key(code: KeyCode) -> Self {
        Self {
            code,
            modifiers: Modifiers {
                ctrl: false,
                shift: false,
                alt: true,
                meta: false,
            },
        }
    }

    pub const fn meta_char(ch: char) -> Self {
        Self {
            code: KeyCode::Char(ch),
            modifiers: Modifiers {
                ctrl: false,
                shift: false,
                alt: false,
                meta: true,
            },
        }
    }

    pub const fn key(code: KeyCode) -> Self {
        Self {
            code,
            modifiers: Modifiers {
                ctrl: false,
                shift: false,
                alt: false,
                meta: false,
            },
        }
    }

    pub const fn esc() -> Self {
        Self::key(KeyCode::Escape)
    }

    pub const fn enter() -> Self {
        Self::key(KeyCode::Enter)
    }

    pub const fn backspace() -> Self {
        Self::key(KeyCode::Backspace)
    }
}

/// Runtime Vim configuration mirrored from `EditorConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VimConfig {
    /// When true, `j`/`k` move by visual (wrapped) line and `gj`/`gk` by logical line.
    pub visual_line_motions: bool,
    /// Spaces inserted/removed by `>`/`<` and Insert `Tab`.
    pub indent_width: usize,
    /// Target column width for `gq` prose reflow.
    pub reflow_width: usize,
    /// Normal-mode hotkey to toggle Markdown task list checkboxes (`- [ ]` <-> `- [x]`).
    pub checklist_toggle_key: Option<char>,
    /// When true (Vim `clipboard=unnamedplus`), unnamed (`"` / `None`) yanks, deletes,
    /// and puts sync natively with the macOS system clipboard (`+`).
    pub sync_system_clipboard: bool,
}

impl Default for VimConfig {
    fn default() -> Self {
        Self {
            visual_line_motions: true,
            indent_width: 4,
            reflow_width: 80,
            checklist_toggle_key: Some('m'),
            sync_system_clipboard: true,
        }
    }
}

/// Viewport scroll command emitted by `zz`, `zt`, `zb`, `Ctrl+D`, `Ctrl+U`, `Ctrl+F`, `Ctrl+B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollCommand {
    CenterCursor,
    CursorToTop,
    CursorToBottom,
    HalfPageDown,
    HalfPageUp,
    PageDown,
    PageUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageSeverity {
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMessage {
    pub text: String,
    pub severity: MessageSeverity,
}

impl StatusMessage {
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            severity: MessageSeverity::Info,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            severity: MessageSeverity::Error,
        }
    }
}

/// Side effects returned from [`VimEngine::handle_key`] for the GPUI host to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VimEffect {
    BufferChanged,
    ModeChanged(VimMode),
    ShowStatus(StatusMessage),
    WriteClipboard(String),
    Scroll(ScrollCommand),
    ExecuteEx(ExCommand),
    ProofNext,
    ProofPrev,
    ProofSuggest,
    ProofAddWord(String),
}

/// Visual selection regions to paint on the editor canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisualSelectionPaint {
    None,
    /// Single contiguous inclusive byte range (Visual Char or Visual Line).
    Range(Range<usize>),
    /// Per-line rectangular byte ranges (Visual Block `Ctrl+V`).
    Block(Vec<(usize, Range<usize>)>),
}

/// Snapshot of what the transient bottom overlay should display (if anything).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlaySnapshot {
    CommandLine {
        prefix: char,
        text: String,
        cursor_byte: usize,
        match_counter: Option<(usize, usize)>,
        suggestions: Vec<ExSuggestion>,
        selected_suggestion: Option<usize>,
    },
    ConfirmSubstitute {
        prompt: String,
    },
    PendingKeys {
        mode_label: &'static str,
        pending: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PendingPrefix {
    #[default]
    None,
    G,
    Z,
    BracketOpen,
    BracketClose,
    CharSearch(CharSearchKind),
    ReplaceChar,
    TextObject(TextObjectScope),
}

#[derive(Debug, Clone, Default)]
struct PendingInput {
    count1: Option<usize>,
    register: Option<char>,
    awaiting_register: bool,
    operator: Option<Operator>,
    count2: Option<usize>,
    prefix: PendingPrefix,
}

impl PendingInput {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn is_active(&self) -> bool {
        self.count1.is_some()
            || self.register.is_some()
            || self.awaiting_register
            || self.operator.is_some()
            || self.count2.is_some()
            || !matches!(self.prefix, PendingPrefix::None)
    }

    fn effective_count(&self) -> usize {
        self.count1
            .unwrap_or(1)
            .saturating_mul(self.count2.unwrap_or(1))
    }

    fn has_explicit_count(&self) -> bool {
        self.count1.is_some() || self.count2.is_some()
    }

    fn push_digit(&mut self, digit: usize) {
        let slot = if self.operator.is_some() {
            &mut self.count2
        } else {
            &mut self.count1
        };
        let next = slot.unwrap_or(0).saturating_mul(10).saturating_add(digit);
        *slot = Some(next.min(100_000));
    }

    fn display(&self) -> String {
        let mut s = String::new();
        if self.awaiting_register {
            s.push('"');
        } else if let Some(r) = self.register {
            s.push('"');
            s.push(r);
        }
        if let Some(c1) = self.count1 {
            s.push_str(&c1.to_string());
        }
        if let Some(op) = self.operator {
            s.push_str(match op {
                Operator::Delete => "d",
                Operator::Change => "c",
                Operator::Yank => "y",
                Operator::Indent => ">",
                Operator::Outdent => "<",
                Operator::ToggleCase => "g~",
                Operator::Lowercase => "gu",
                Operator::Uppercase => "gU",
                Operator::Reflow => "gq",
            });
        }
        if let Some(c2) = self.count2 {
            s.push_str(&c2.to_string());
        }
        match self.prefix {
            PendingPrefix::None => {}
            PendingPrefix::G => s.push('g'),
            PendingPrefix::Z => s.push('z'),
            PendingPrefix::BracketOpen => s.push('['),
            PendingPrefix::BracketClose => s.push(']'),
            PendingPrefix::CharSearch(CharSearchKind::FindForward) => s.push('f'),
            PendingPrefix::CharSearch(CharSearchKind::FindBackward) => s.push('F'),
            PendingPrefix::CharSearch(CharSearchKind::TillForward) => s.push('t'),
            PendingPrefix::CharSearch(CharSearchKind::TillBackward) => s.push('T'),
            PendingPrefix::ReplaceChar => s.push('r'),
            PendingPrefix::TextObject(TextObjectScope::Inner) => s.push('i'),
            PendingPrefix::TextObject(TextObjectScope::Around) => s.push('a'),
        }
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsertEntry {
    BeforeCursor,
    AfterCursor,
    LineStartNonBlank,
    LineEnd,
    OpenBelow,
    OpenAbove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InsertEvent {
    Text(String),
    Backspace,
    Delete,
}

#[derive(Debug, Clone)]
enum ActiveInsertRecord {
    Plain {
        entry: InsertEntry,
        count: usize,
        events: Vec<InsertEvent>,
    },
    ChangeMotion {
        motion: Motion,
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    ChangeLine {
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    ChangeTextObject {
        obj: TextObject,
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    SubstituteChar {
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    ChangeToEol {
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    VisualBlockInsert {
        rect: VisualBlockRect,
        append: bool,
        inserted: String,
    },
}

impl ActiveInsertRecord {
    fn push_event(&mut self, ev: InsertEvent) {
        match self {
            Self::Plain { events, .. }
            | Self::ChangeMotion { events, .. }
            | Self::ChangeLine { events, .. }
            | Self::ChangeTextObject { events, .. }
            | Self::SubstituteChar { events, .. }
            | Self::ChangeToEol { events, .. } => {
                if let (Some(InsertEvent::Text(prev)), InsertEvent::Text(s)) =
                    (events.last_mut(), &ev)
                {
                    prev.push_str(s);
                } else {
                    events.push(ev);
                }
            }
            Self::VisualBlockInsert { inserted, .. } => match ev {
                InsertEvent::Text(s) => inserted.push_str(&s),
                InsertEvent::Backspace => {
                    inserted.pop();
                }
                InsertEvent::Delete => {}
            },
        }
    }
}

#[derive(Debug, Clone)]
enum RepeatableChange {
    OperatorMotion {
        op: Operator,
        motion: Motion,
        count: usize,
        reg: Option<char>,
    },
    OperatorLine {
        op: Operator,
        count: usize,
        reg: Option<char>,
    },
    OperatorTextObject {
        op: Operator,
        obj: TextObject,
        count: usize,
        reg: Option<char>,
    },
    DeleteChar {
        forward: bool,
        count: usize,
        reg: Option<char>,
    },
    DeleteToEol {
        count: usize,
        reg: Option<char>,
    },
    ToggleCaseChar {
        count: usize,
    },
    ToggleChecklist {
        count: usize,
    },
    JoinLines {
        count: usize,
        preserve_spaces: bool,
    },
    ReplaceChar {
        ch: char,
        count: usize,
    },
    Put {
        after: bool,
        count: usize,
        reg: Option<char>,
    },
    InsertSession {
        entry: InsertEntry,
        count: usize,
        events: Vec<InsertEvent>,
    },
    ChangeMotion {
        motion: Motion,
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    ChangeLine {
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    ChangeTextObject {
        obj: TextObject,
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    SubstituteChar {
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    ChangeToEol {
        count: usize,
        reg: Option<char>,
        events: Vec<InsertEvent>,
    },
    ReplaceModeSession {
        typed: String,
    },
    VisualBlockInsert {
        height: usize,
        append: bool,
        inserted: String,
    },
}

#[derive(Debug, Clone)]
struct ReplaceStep {
    offset: usize,
    overwritten: Option<char>,
    inserted_len: usize,
}

#[derive(Debug, Clone, Default)]
struct CommandInput {
    text: String,
    cursor_byte: usize,
    history_idx: Option<usize>,
    saved_draft: String,
}

impl CommandInput {
    fn reset(&mut self, initial: &str) {
        self.text = initial.to_string();
        self.cursor_byte = self.text.len();
        self.history_idx = None;
        self.saved_draft.clear();
    }

    fn insert_str(&mut self, s: &str) {
        self.text.insert_str(self.cursor_byte, s);
        self.cursor_byte += s.len();
        self.history_idx = None;
    }

    fn backspace(&mut self) -> bool {
        if self.text.is_empty() {
            return false;
        }
        if self.cursor_byte == 0 {
            return true;
        }
        let prev = self.text[..self.cursor_byte]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.text.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        self.history_idx = None;
        true
    }

    fn delete_forward(&mut self) {
        if self.cursor_byte >= self.text.len() {
            return;
        }
        let next = self.text[self.cursor_byte..]
            .chars()
            .next()
            .map(|c| self.cursor_byte + c.len_utf8())
            .unwrap_or(self.text.len());
        self.text.drain(self.cursor_byte..next);
        self.history_idx = None;
    }

    fn move_left(&mut self) {
        if self.cursor_byte > 0 {
            self.cursor_byte = self.text[..self.cursor_byte]
                .char_indices()
                .next_back()
                .map(|(i, _)| i)
                .unwrap_or(0);
        }
    }

    fn move_right(&mut self) {
        if self.cursor_byte < self.text.len()
            && let Some(ch) = self.text[self.cursor_byte..].chars().next()
        {
            self.cursor_byte += ch.len_utf8();
        }
    }

    fn history_prev(&mut self, history: &[String]) {
        if history.is_empty() {
            return;
        }
        let next_idx = match self.history_idx {
            None => {
                self.saved_draft = self.text.clone();
                history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_idx = Some(next_idx);
        self.text = history[next_idx].clone();
        self.cursor_byte = self.text.len();
    }

    fn history_next(&mut self, history: &[String]) {
        let Some(cur) = self.history_idx else {
            return;
        };
        if cur + 1 >= history.len() {
            self.history_idx = None;
            self.text = self.saved_draft.clone();
            self.cursor_byte = self.text.len();
        } else {
            let next_idx = cur + 1;
            self.history_idx = Some(next_idx);
            self.text = history[next_idx].clone();
            self.cursor_byte = self.text.len();
        }
    }
}

/// Core stateful Vim engine owned by an editor view (or instantiated directly in unit tests).
#[derive(Debug, Clone)]
pub struct VimEngine {
    mode: VimMode,
    pub config: VimConfig,
    pub registers: RegisterStore,
    pub search: SearchState,
    pending: PendingInput,
    visual_anchor: usize,
    last_visual_lines: Option<(usize, usize)>,
    last_visual_byte_range: Option<Range<usize>>,
    desired_col: Option<usize>,
    desired_x: Option<f32>,
    last_char_search: Option<LastCharSearch>,
    last_change: Option<RepeatableChange>,
    active_insert: Option<ActiveInsertRecord>,
    replace_history: Vec<ReplaceStep>,
    replace_typed: String,
    command_input: CommandInput,
    ex_history: Vec<String>,
    ex_completion_ctx: ExCompletionContext,
    ex_completion_seed: Option<String>,
    ex_completion_index: Option<usize>,
    search_origin_cursor: usize,
    search_match_counter: Option<(usize, usize)>,
    confirm_sub: Option<ConfirmSubstituteState>,
}

impl Default for VimEngine {
    fn default() -> Self {
        Self::new(VimConfig::default())
    }
}

impl VimEngine {
    pub fn new(config: VimConfig) -> Self {
        let mut registers = RegisterStore::new();
        registers.sync_system_clipboard = config.sync_system_clipboard;
        Self {
            mode: VimMode::Normal,
            config,
            registers,
            search: SearchState::new(),
            pending: PendingInput::default(),
            visual_anchor: 0,
            last_visual_lines: None,
            last_visual_byte_range: None,
            desired_col: None,
            desired_x: None,
            last_char_search: None,
            last_change: None,
            active_insert: None,
            replace_history: Vec::new(),
            replace_typed: String::new(),
            command_input: CommandInput::default(),
            ex_history: Vec::new(),
            ex_completion_ctx: ExCompletionContext::default(),
            ex_completion_seed: None,
            ex_completion_index: None,
            search_origin_cursor: 0,
            search_match_counter: None,
            confirm_sub: None,
        }
    }

    pub fn mode(&self) -> VimMode {
        self.mode
    }

    pub fn cursor_shape(&self) -> CursorShape {
        match self.mode {
            VimMode::Insert => CursorShape::Bar,
            VimMode::Replace => CursorShape::Underline,
            VimMode::Normal if self.pending.operator.is_some() => CursorShape::HalfBlock,
            VimMode::Normal
            | VimMode::Visual(_)
            | VimMode::CommandLine
            | VimMode::Search(_)
            | VimMode::ConfirmSubstitute => CursorShape::Block,
        }
    }

    pub fn pending_display(&self) -> String {
        self.pending.display()
    }

    /// Returns `true` when Vim is in the middle of a multi-key sequence
    /// (count prefix, register selection, operator-pending, or prefix such as `g`/`z`/`[`/`]`/`f`/`t`/`r`).
    pub fn has_pending_input(&self) -> bool {
        self.pending.is_active()
    }

    /// Returns `true` when the engine is awaiting a literal character argument
    /// (e.g. `f`/`t`/`r`/`"` or Replace/CommandLine/Search/Insert modes) where
    /// macOS Option-composed characters (`key_char`) should be preserved verbatim.
    pub fn expects_literal_char(&self) -> bool {
        match self.mode {
            VimMode::Normal | VimMode::Visual(_) => {
                self.pending.awaiting_register
                    || matches!(
                        self.pending.prefix,
                        PendingPrefix::ReplaceChar | PendingPrefix::CharSearch(_)
                    )
            }
            _ => true,
        }
    }

    /// Update dynamic Ex command completion context (available themes, registered vaults).
    pub fn set_ex_completion_context(&mut self, ctx: ExCompletionContext) {
        self.ex_completion_ctx = ctx;
    }

    fn reset_ex_completion(&mut self) {
        self.ex_completion_seed = None;
        self.ex_completion_index = None;
    }

    /// Return the current overlay snapshot for the GPUI transient bottom bar, if active.
    pub fn overlay_snapshot(&self) -> Option<OverlaySnapshot> {
        match self.mode {
            VimMode::CommandLine => {
                let query = self
                    .ex_completion_seed
                    .as_deref()
                    .unwrap_or(&self.command_input.text);
                let suggestions = suggest_ex_commands(query, &self.ex_completion_ctx);
                let selected_suggestion = self
                    .ex_completion_index
                    .filter(|&idx| idx < suggestions.len());
                Some(OverlaySnapshot::CommandLine {
                    prefix: ':',
                    text: self.command_input.text.clone(),
                    cursor_byte: self.command_input.cursor_byte,
                    match_counter: None,
                    suggestions,
                    selected_suggestion,
                })
            }
            VimMode::Search(dir) => Some(OverlaySnapshot::CommandLine {
                prefix: if dir == SearchDirection::Forward {
                    '/'
                } else {
                    '?'
                },
                text: self.command_input.text.clone(),
                cursor_byte: self.command_input.cursor_byte,
                match_counter: self.search_match_counter,
                suggestions: Vec::new(),
                selected_suggestion: None,
            }),
            VimMode::ConfirmSubstitute => {
                self.confirm_sub
                    .as_ref()
                    .map(|c| OverlaySnapshot::ConfirmSubstitute {
                        prompt: c.prompt_text(),
                    })
            }
            _ => {
                let pending = self.pending.display();
                if !pending.is_empty() {
                    Some(OverlaySnapshot::PendingKeys {
                        mode_label: self.mode.banner_label(),
                        pending,
                    })
                } else {
                    None
                }
            }
        }
    }

    /// Compute the visual selection geometry for painting on the canvas.
    pub fn visual_selection_paint(&self, buffer: &TextBuffer) -> VisualSelectionPaint {
        match self.mode {
            VimMode::Visual(VisualKind::Char) => {
                let (range, _) = self.visual_char_or_line_range(buffer, VisualKind::Char);
                VisualSelectionPaint::Range(range)
            }
            VimMode::Visual(VisualKind::Line) => {
                let (range, _) = self.visual_char_or_line_range(buffer, VisualKind::Line);
                VisualSelectionPaint::Range(range)
            }
            VimMode::Visual(VisualKind::Block) => {
                let rect =
                    VisualBlockRect::from_offsets(buffer, self.visual_anchor, buffer.cursor());
                VisualSelectionPaint::Block(rect.line_byte_ranges(buffer))
            }
            VimMode::ConfirmSubstitute => {
                if let Some(m) = self.confirm_sub.as_ref().and_then(|c| c.current_match()) {
                    VisualSelectionPaint::Range(m.clone())
                } else {
                    VisualSelectionPaint::None
                }
            }
            _ => {
                let sel = buffer.selection().range();
                if sel.is_empty() {
                    VisualSelectionPaint::None
                } else {
                    VisualSelectionPaint::Range(sel)
                }
            }
        }
    }

    /// Return the currently selected byte range when in Visual mode (or non-empty mouse selection).
    pub fn active_visual_byte_range(&self, buffer: &TextBuffer) -> Option<Range<usize>> {
        match self.mode {
            VimMode::Visual(VisualKind::Char) => {
                let (range, _) = self.visual_char_or_line_range(buffer, VisualKind::Char);
                (!range.is_empty()).then_some(range)
            }
            VimMode::Visual(VisualKind::Line) => {
                let (range, _) = self.visual_char_or_line_range(buffer, VisualKind::Line);
                (!range.is_empty()).then_some(range)
            }
            VimMode::Visual(VisualKind::Block) => {
                let rect =
                    VisualBlockRect::from_offsets(buffer, self.visual_anchor, buffer.cursor());
                let ranges = rect.line_byte_ranges(buffer);
                let start = ranges.first()?.1.start;
                let end = ranges.last()?.1.end;
                (start < end).then_some(start..end)
            }
            _ => {
                let sel = buffer.selection().range();
                (!sel.is_empty()).then_some(sel)
            }
        }
    }

    /// Return the exact byte range captured when `:` was pressed from Visual mode (`:'<,'>...`).
    pub fn last_visual_byte_range(&self) -> Option<Range<usize>> {
        self.last_visual_byte_range.clone()
    }

    /// Return the currently selected text (works in Visual Char/Line/Block and mouse selections).
    pub fn selected_text(&self, buffer: &TextBuffer) -> String {
        match self.mode {
            VimMode::Visual(VisualKind::Char) => {
                let (range, _) = self.visual_char_or_line_range(buffer, VisualKind::Char);
                buffer.slice_bytes(range)
            }
            VimMode::Visual(VisualKind::Line) => {
                let (range, _) = self.visual_char_or_line_range(buffer, VisualKind::Line);
                buffer.slice_bytes(range)
            }
            VimMode::Visual(VisualKind::Block) => {
                let rect =
                    VisualBlockRect::from_offsets(buffer, self.visual_anchor, buffer.cursor());
                rect.line_byte_ranges(buffer)
                    .into_iter()
                    .map(|(_, r)| buffer.slice_bytes(r))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            _ => buffer.selected_text(),
        }
    }

    /// Currently highlighted search match ranges (for incremental search and active search).
    pub fn search_highlight_ranges(&mut self, buffer: &TextBuffer) -> Vec<Range<usize>> {
        if let VimMode::Search(_) = self.mode {
            if self.command_input.text.is_empty() {
                return Vec::new();
            }
            let pat = self.command_input.text.clone();
            return self.search.sync_matches(buffer, &pat).to_vec();
        }
        self.search.highlighted_matches(buffer).to_vec()
    }

    /// Force transition to Normal mode (e.g., on mouse click or external command).
    pub fn enter_normal_mode(&mut self, buffer: &mut TextBuffer) -> Vec<VimEffect> {
        let mut effects = Vec::new();
        if self.mode == VimMode::Insert {
            self.finish_insert_session(buffer, &mut effects);
        } else if self.mode == VimMode::Replace {
            self.finish_replace_session(buffer);
        }
        self.pending.clear();
        self.confirm_sub = None;
        let prev = self.mode;
        self.mode = VimMode::Normal;
        let clamped = clamp_normal_cursor(buffer, buffer.cursor());
        buffer.set_cursor(clamped);
        if prev != VimMode::Normal {
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
        }
        effects
    }

    /// Enter Visual mode programmatically (e.g., mouse drag, double-click, triple-click, Cmd+A).
    pub fn set_visual_selection(
        &mut self,
        buffer: &mut TextBuffer,
        kind: VisualKind,
        anchor: usize,
        head: usize,
    ) -> Vec<VimEffect> {
        let mut effects = Vec::new();
        if self.mode == VimMode::Insert {
            self.finish_insert_session(buffer, &mut effects);
        }
        self.pending.clear();
        self.visual_anchor = buffer.clamp_to_char_boundary(anchor);
        let head = clamp_normal_cursor(buffer, head);
        buffer.set_cursor(head);
        let target_mode = VimMode::Visual(kind);
        if self.mode != target_mode {
            self.mode = target_mode;
            effects.push(VimEffect::ModeChanged(target_mode));
        }
        effects
    }

    /// Record text inserted through macOS IME (`EntityInputHandler`) while in Insert or Replace mode.
    pub fn record_ime_text(&mut self, text: &str) {
        if self.mode == VimMode::Insert
            && let Some(rec) = self.active_insert.as_mut()
        {
            rec.push_event(InsertEvent::Text(text.to_string()));
        }
    }

    /// Handle a single keystroke, mutating `buffer` and returning host [`VimEffect`]s.
    pub fn handle_key(
        &mut self,
        key: KeyInput,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
        system_clipboard: Option<&str>,
    ) -> Vec<VimEffect> {
        self.registers.sync_system_clipboard = self.config.sync_system_clipboard;
        match self.mode {
            VimMode::Normal => self.handle_normal(key, buffer, layout, system_clipboard),
            VimMode::Insert => self.handle_insert(key, buffer),
            VimMode::Visual(kind) => {
                self.handle_visual(kind, key, buffer, layout, system_clipboard)
            }
            VimMode::Replace => self.handle_replace(key, buffer),
            VimMode::CommandLine => self.handle_command_line(key, buffer),
            VimMode::Search(dir) => self.handle_search_input(dir, key, buffer),
            VimMode::ConfirmSubstitute => self.handle_confirm_substitute(key, buffer),
        }
    }

    // -------------------------------------------------------------------------
    // Normal Mode
    // -------------------------------------------------------------------------

    fn handle_normal(
        &mut self,
        key: KeyInput,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
        system_clipboard: Option<&str>,
    ) -> Vec<VimEffect> {
        let mut effects = Vec::new();

        // Escape or Ctrl+[ cancels pending state cleanly.
        if key.code == KeyCode::Escape
            || (key.modifiers.ctrl && matches!(key.code, KeyCode::Char('[') | KeyCode::Char('c')))
        {
            self.pending.clear();
            return effects;
        }

        // Ctrl-modified Normal commands (Ctrl+V, Ctrl+R, Ctrl+D, Ctrl+U, Ctrl+F, Ctrl+B).
        if key.modifiers.ctrl {
            if let KeyCode::Char(ch) = key.code {
                match ch.to_ascii_lowercase() {
                    'v' => {
                        self.pending.clear();
                        let cur = clamp_normal_cursor(buffer, buffer.cursor());
                        buffer.set_cursor(cur);
                        self.visual_anchor = cur;
                        self.mode = VimMode::Visual(VisualKind::Block);
                        effects.push(VimEffect::ModeChanged(self.mode));
                        return effects;
                    }
                    'r' => {
                        let count = self.pending.effective_count();
                        self.pending.clear();
                        let mut changed = false;
                        for _ in 0..count {
                            if buffer.redo() {
                                changed = true;
                            } else {
                                break;
                            }
                        }
                        if changed {
                            let cur = clamp_normal_cursor(buffer, buffer.cursor());
                            buffer.set_cursor(cur);
                            effects.push(VimEffect::BufferChanged);
                        } else {
                            effects.push(VimEffect::ShowStatus(StatusMessage::info(
                                "Already at newest change",
                            )));
                        }
                        return effects;
                    }
                    'd' => {
                        let rows = (layout.viewport_rows() / 2).max(1) as isize;
                        self.scroll_move_vertical(buffer, layout, rows);
                        self.pending.clear();
                        effects.push(VimEffect::Scroll(ScrollCommand::HalfPageDown));
                        return effects;
                    }
                    'u' => {
                        let rows = (layout.viewport_rows() / 2).max(1) as isize;
                        self.scroll_move_vertical(buffer, layout, -rows);
                        self.pending.clear();
                        effects.push(VimEffect::Scroll(ScrollCommand::HalfPageUp));
                        return effects;
                    }
                    'f' => {
                        let rows = layout.viewport_rows().saturating_sub(2).max(1) as isize;
                        self.scroll_move_vertical(buffer, layout, rows);
                        self.pending.clear();
                        effects.push(VimEffect::Scroll(ScrollCommand::PageDown));
                        return effects;
                    }
                    'b' => {
                        let rows = layout.viewport_rows().saturating_sub(2).max(1) as isize;
                        self.scroll_move_vertical(buffer, layout, -rows);
                        self.pending.clear();
                        effects.push(VimEffect::Scroll(ScrollCommand::PageUp));
                        return effects;
                    }
                    _ => {
                        self.pending.clear();
                        return effects;
                    }
                }
            }
            return effects;
        }

        // Arrow keys in Normal mode behave like h/j/k/l; Option+Left/Right jump by word.
        let ch = match key.code {
            KeyCode::Char(c) => c,
            KeyCode::Left => {
                let motion = if key.modifiers.alt {
                    Motion::WordBackward
                } else {
                    Motion::Left
                };
                self.dispatch_normal_motion(motion, buffer, layout, &mut effects);
                return effects;
            }
            KeyCode::Right => {
                let motion = if key.modifiers.alt {
                    Motion::WordEnd
                } else {
                    Motion::Right
                };
                self.dispatch_normal_motion(motion, buffer, layout, &mut effects);
                return effects;
            }
            KeyCode::Down => {
                self.dispatch_normal_motion(
                    Motion::Down {
                        visual: self.config.visual_line_motions,
                    },
                    buffer,
                    layout,
                    &mut effects,
                );
                return effects;
            }
            KeyCode::Up => {
                self.dispatch_normal_motion(
                    Motion::Up {
                        visual: self.config.visual_line_motions,
                    },
                    buffer,
                    layout,
                    &mut effects,
                );
                return effects;
            }
            KeyCode::Home => {
                self.dispatch_normal_motion(Motion::LineStart, buffer, layout, &mut effects);
                return effects;
            }
            KeyCode::End => {
                self.dispatch_normal_motion(Motion::LineEnd, buffer, layout, &mut effects);
                return effects;
            }
            KeyCode::Backspace => {
                self.dispatch_normal_motion(Motion::Left, buffer, layout, &mut effects);
                return effects;
            }
            KeyCode::Enter => {
                let count = self.pending.effective_count();
                self.pending.clear();
                let cur_line = buffer.byte_to_line(buffer.cursor());
                let target_line = (cur_line + count).min(buffer.len_lines().saturating_sub(1));
                let pos = first_non_blank_on_line(buffer, target_line);
                buffer.set_cursor(pos);
                self.desired_col = Some(byte_offset_to_char_col(buffer, pos));
                self.desired_x = None;
                return effects;
            }
            KeyCode::PageUp => {
                let rows = layout.viewport_rows().saturating_sub(2).max(1) as isize;
                self.scroll_move_vertical(buffer, layout, -rows);
                self.pending.clear();
                effects.push(VimEffect::Scroll(ScrollCommand::PageUp));
                return effects;
            }
            KeyCode::PageDown => {
                let rows = layout.viewport_rows().saturating_sub(2).max(1) as isize;
                self.scroll_move_vertical(buffer, layout, rows);
                self.pending.clear();
                effects.push(VimEffect::Scroll(ScrollCommand::PageDown));
                return effects;
            }
            _ => return effects,
        };

        // 1. Awaiting register character after `"`.
        if self.pending.awaiting_register {
            self.pending.awaiting_register = false;
            if is_valid_register(ch) {
                self.pending.register = Some(ch);
            } else {
                self.pending.clear();
            }
            return effects;
        }

        // 2. Active multi-key prefixes (`r`, `f/F/t/T`, `i/a` text object, `g`, `z`, `[`, `]`).
        match self.pending.prefix {
            PendingPrefix::ReplaceChar => {
                let count = self.pending.effective_count();
                self.pending.clear();
                if replace_chars_inline(buffer, ch, count).is_some() {
                    self.last_change = Some(RepeatableChange::ReplaceChar { ch, count });
                    effects.push(VimEffect::BufferChanged);
                }
                return effects;
            }
            PendingPrefix::CharSearch(kind) => {
                self.pending.prefix = PendingPrefix::None;
                self.last_char_search = Some(LastCharSearch { kind, ch });
                self.dispatch_normal_motion(
                    Motion::CharSearch {
                        kind,
                        ch,
                        is_repeat: false,
                    },
                    buffer,
                    layout,
                    &mut effects,
                );
                return effects;
            }
            PendingPrefix::TextObject(scope) => {
                self.pending.prefix = PendingPrefix::None;
                if let Some(op) = self.pending.operator
                    && let Some(obj) = TextObject::from_char(scope, ch)
                {
                    let count = self.pending.effective_count();
                    let reg = self.pending.register;
                    self.pending.clear();
                    self.apply_operator_text_object(op, obj, count, reg, buffer, &mut effects);
                } else {
                    self.pending.clear();
                }
                return effects;
            }
            PendingPrefix::G => {
                self.pending.prefix = PendingPrefix::None;
                self.handle_normal_g_prefix(ch, buffer, layout, &mut effects);
                return effects;
            }
            PendingPrefix::Z => {
                self.pending.prefix = PendingPrefix::None;
                self.pending.clear();
                match ch {
                    'z' => effects.push(VimEffect::Scroll(ScrollCommand::CenterCursor)),
                    't' => effects.push(VimEffect::Scroll(ScrollCommand::CursorToTop)),
                    'b' => effects.push(VimEffect::Scroll(ScrollCommand::CursorToBottom)),
                    '=' => effects.push(VimEffect::ProofSuggest),
                    'g' => {
                        let word_range = buffer.word_range_at(buffer.cursor());
                        let word = buffer.slice_bytes(word_range).trim().to_string();
                        if !word.is_empty() {
                            effects.push(VimEffect::ProofAddWord(word));
                        }
                    }
                    _ => {}
                }
                return effects;
            }
            PendingPrefix::BracketOpen => {
                self.pending.clear();
                if ch == 's' {
                    effects.push(VimEffect::ProofPrev);
                }
                return effects;
            }
            PendingPrefix::BracketClose => {
                self.pending.clear();
                if ch == 's' {
                    effects.push(VimEffect::ProofNext);
                }
                return effects;
            }
            PendingPrefix::None => {}
        }

        // 3. Register selection (`"`).
        if ch == '"' && self.pending.operator.is_none() {
            self.pending.awaiting_register = true;
            return effects;
        }

        // 4. Numeric counts (`1`..`9`, or `0` when already accumulating a count).
        if ch.is_ascii_digit() {
            let digit = (ch as usize) - ('0' as usize);
            let accumulating = if self.pending.operator.is_some() {
                self.pending.count2.is_some()
            } else {
                self.pending.count1.is_some()
            };
            if digit != 0 || accumulating {
                self.pending.push_digit(digit);
                return effects;
            }
        }

        // 5. Operator-pending doubled linewise operators (`dd`, `cc`, `yy`, `>>`, `<<`) and text objects (`i`/`a`).
        if let Some(op) = self.pending.operator {
            let doubled = matches!(
                (op, ch),
                (Operator::Delete, 'd')
                    | (Operator::Change, 'c')
                    | (Operator::Yank, 'y')
                    | (Operator::Indent, '>')
                    | (Operator::Outdent, '<')
                    | (Operator::ToggleCase, '~')
            );
            if doubled {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.apply_operator_lines(op, count, reg, buffer, &mut effects);
                return effects;
            }
            if ch == 'i' {
                self.pending.prefix = PendingPrefix::TextObject(TextObjectScope::Inner);
                return effects;
            }
            if ch == 'a' {
                self.pending.prefix = PendingPrefix::TextObject(TextObjectScope::Around);
                return effects;
            }
        }

        // 5b. Configurable Normal-mode Markdown checklist toggle hotkey (default: `m`).
        if self.pending.operator.is_none() && self.config.checklist_toggle_key == Some(ch) {
            let count = self.pending.effective_count();
            self.pending.clear();
            if self.toggle_checklist_lines(count, buffer) {
                self.last_change = Some(RepeatableChange::ToggleChecklist { count });
                effects.push(VimEffect::BufferChanged);
            }
            return effects;
        }

        // 6. Standard Normal-mode commands & motions.
        match ch {
            // Prefixes
            'g' => {
                self.pending.prefix = PendingPrefix::G;
            }
            'z' if self.pending.operator.is_none() => {
                self.pending.prefix = PendingPrefix::Z;
            }
            '[' if self.pending.operator.is_none() => {
                self.pending.prefix = PendingPrefix::BracketOpen;
            }
            ']' if self.pending.operator.is_none() => {
                self.pending.prefix = PendingPrefix::BracketClose;
            }
            'f' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::FindForward),
            'F' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::FindBackward),
            't' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::TillForward),
            'T' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::TillBackward),
            ';' => {
                if let Some(last) = self.last_char_search {
                    self.dispatch_normal_motion(
                        Motion::CharSearch {
                            kind: last.kind,
                            ch: last.ch,
                            is_repeat: true,
                        },
                        buffer,
                        layout,
                        &mut effects,
                    );
                } else {
                    self.pending.clear();
                }
            }
            ',' => {
                if let Some(last) = self.last_char_search {
                    self.dispatch_normal_motion(
                        Motion::CharSearch {
                            kind: last.kind.reversed(),
                            ch: last.ch,
                            is_repeat: true,
                        },
                        buffer,
                        layout,
                        &mut effects,
                    );
                } else {
                    self.pending.clear();
                }
            }

            // Motions
            'h' => {
                let motion = if key.modifiers.alt || key.modifiers.meta {
                    Motion::WordBackward
                } else {
                    Motion::Left
                };
                self.dispatch_normal_motion(motion, buffer, layout, &mut effects);
            }
            'l' => {
                let motion = if key.modifiers.alt || key.modifiers.meta {
                    Motion::WordEnd
                } else {
                    Motion::Right
                };
                self.dispatch_normal_motion(motion, buffer, layout, &mut effects);
            }
            ' ' => self.dispatch_normal_motion(Motion::Right, buffer, layout, &mut effects),
            'j' => self.dispatch_normal_motion(
                Motion::Down {
                    visual: self.config.visual_line_motions,
                },
                buffer,
                layout,
                &mut effects,
            ),
            'k' => self.dispatch_normal_motion(
                Motion::Up {
                    visual: self.config.visual_line_motions,
                },
                buffer,
                layout,
                &mut effects,
            ),
            'w' => self.dispatch_normal_motion(Motion::WordForward, buffer, layout, &mut effects),
            'b' => self.dispatch_normal_motion(Motion::WordBackward, buffer, layout, &mut effects),
            'e' => self.dispatch_normal_motion(Motion::WordEnd, buffer, layout, &mut effects),
            'W' => {
                self.dispatch_normal_motion(Motion::BigWordForward, buffer, layout, &mut effects)
            }
            'B' => {
                self.dispatch_normal_motion(Motion::BigWordBackward, buffer, layout, &mut effects)
            }
            'E' => self.dispatch_normal_motion(Motion::BigWordEnd, buffer, layout, &mut effects),
            '0' => self.dispatch_normal_motion(Motion::LineStart, buffer, layout, &mut effects),
            '^' => self.dispatch_normal_motion(Motion::FirstNonBlank, buffer, layout, &mut effects),
            '$' => self.dispatch_normal_motion(Motion::LineEnd, buffer, layout, &mut effects),
            'G' => {
                let explicit = self.pending.has_explicit_count();
                self.dispatch_normal_motion(
                    Motion::DocEnd {
                        explicit_line: explicit,
                    },
                    buffer,
                    layout,
                    &mut effects,
                );
            }
            '%' => self.dispatch_normal_motion(Motion::MatchingPair, buffer, layout, &mut effects),
            '{' => {
                self.dispatch_normal_motion(Motion::ParagraphBackward, buffer, layout, &mut effects)
            }
            '}' => {
                self.dispatch_normal_motion(Motion::ParagraphForward, buffer, layout, &mut effects)
            }
            '(' => {
                self.dispatch_normal_motion(Motion::SentenceBackward, buffer, layout, &mut effects)
            }
            ')' => {
                self.dispatch_normal_motion(Motion::SentenceForward, buffer, layout, &mut effects)
            }
            'H' => self.dispatch_normal_motion(Motion::ViewportTop, buffer, layout, &mut effects),
            'M' => {
                self.dispatch_normal_motion(Motion::ViewportMiddle, buffer, layout, &mut effects)
            }
            'L' => {
                self.dispatch_normal_motion(Motion::ViewportBottom, buffer, layout, &mut effects)
            }

            // Operators (when not already operator-pending)
            'd' if self.pending.operator.is_none() => {
                self.pending.operator = Some(Operator::Delete);
            }
            'c' if self.pending.operator.is_none() => {
                self.pending.operator = Some(Operator::Change);
            }
            'y' if self.pending.operator.is_none() => {
                self.pending.operator = Some(Operator::Yank);
            }
            '>' if self.pending.operator.is_none() => {
                self.pending.operator = Some(Operator::Indent);
            }
            '<' if self.pending.operator.is_none() => {
                self.pending.operator = Some(Operator::Outdent);
            }

            // Insert entry modes
            'i' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.begin_insert(InsertEntry::BeforeCursor, count, buffer, &mut effects);
            }
            'a' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.begin_insert(InsertEntry::AfterCursor, count, buffer, &mut effects);
            }
            'I' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.begin_insert(InsertEntry::LineStartNonBlank, count, buffer, &mut effects);
            }
            'A' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.begin_insert(InsertEntry::LineEnd, count, buffer, &mut effects);
            }
            'o' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.begin_insert(InsertEntry::OpenBelow, count, buffer, &mut effects);
            }
            'O' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.begin_insert(InsertEntry::OpenAbove, count, buffer, &mut effects);
            }

            // Visual modes
            'v' => {
                self.pending.clear();
                let cur = clamp_normal_cursor(buffer, buffer.cursor());
                buffer.set_cursor(cur);
                self.visual_anchor = cur;
                self.mode = VimMode::Visual(VisualKind::Char);
                effects.push(VimEffect::ModeChanged(self.mode));
            }
            'V' => {
                self.pending.clear();
                let cur = clamp_normal_cursor(buffer, buffer.cursor());
                buffer.set_cursor(cur);
                self.visual_anchor = cur;
                self.mode = VimMode::Visual(VisualKind::Line);
                effects.push(VimEffect::ModeChanged(self.mode));
            }

            // Replace mode & single-char replace
            'R' => {
                self.pending.clear();
                self.replace_history.clear();
                self.replace_typed.clear();
                buffer.end_edit_group();
                buffer.begin_edit_group();
                self.mode = VimMode::Replace;
                effects.push(VimEffect::ModeChanged(VimMode::Replace));
            }
            'r' => {
                self.pending.prefix = PendingPrefix::ReplaceChar;
            }

            // Shorthand editing commands
            'x' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.delete_chars(true, count, reg, buffer, &mut effects);
                self.last_change = Some(RepeatableChange::DeleteChar {
                    forward: true,
                    count,
                    reg,
                });
            }
            'X' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.delete_chars(false, count, reg, buffer, &mut effects);
                self.last_change = Some(RepeatableChange::DeleteChar {
                    forward: false,
                    count,
                    reg,
                });
            }
            's' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.substitute_chars(count, reg, buffer, &mut effects);
            }
            'S' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.apply_operator_lines(Operator::Change, count, reg, buffer, &mut effects);
            }
            'D' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.delete_to_eol(count, reg, buffer, &mut effects);
                self.last_change = Some(RepeatableChange::DeleteToEol { count, reg });
            }
            'C' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.change_to_eol(count, reg, buffer, &mut effects);
            }
            'Y' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                self.apply_operator_lines(Operator::Yank, count, reg, buffer, &mut effects);
            }
            'p' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                let content = self.registers.read(reg, system_clipboard);
                if !content.is_empty() {
                    put_register(buffer, &content, true, count);
                    self.desired_col = Some(byte_offset_to_char_col(buffer, buffer.cursor()));
                    self.desired_x = None;
                    self.last_change = Some(RepeatableChange::Put {
                        after: true,
                        count,
                        reg,
                    });
                    effects.push(VimEffect::BufferChanged);
                }
            }
            'P' => {
                let count = self.pending.effective_count();
                let reg = self.pending.register;
                self.pending.clear();
                let content = self.registers.read(reg, system_clipboard);
                if !content.is_empty() {
                    put_register(buffer, &content, false, count);
                    self.desired_col = Some(byte_offset_to_char_col(buffer, buffer.cursor()));
                    self.desired_x = None;
                    self.last_change = Some(RepeatableChange::Put {
                        after: false,
                        count,
                        reg,
                    });
                    effects.push(VimEffect::BufferChanged);
                }
            }
            'J' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                join_lines(buffer, count, false);
                self.last_change = Some(RepeatableChange::JoinLines {
                    count,
                    preserve_spaces: false,
                });
                effects.push(VimEffect::BufferChanged);
            }
            '~' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.toggle_case_chars(count, buffer, &mut effects);
                self.last_change = Some(RepeatableChange::ToggleCaseChar { count });
            }

            // Undo & dot-repeat
            'u' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                let mut changed = false;
                for _ in 0..count {
                    if buffer.undo() {
                        changed = true;
                    } else {
                        break;
                    }
                }
                if changed {
                    let cur = clamp_normal_cursor(buffer, buffer.cursor());
                    buffer.set_cursor(cur);
                    self.desired_col = Some(byte_offset_to_char_col(buffer, cur));
                    self.desired_x = None;
                    effects.push(VimEffect::BufferChanged);
                } else {
                    effects.push(VimEffect::ShowStatus(StatusMessage::info(
                        "Already at oldest change",
                    )));
                }
            }
            '.' => {
                let override_count = self.pending.count1;
                self.pending.clear();
                self.repeat_last_change(
                    override_count,
                    buffer,
                    layout,
                    system_clipboard,
                    &mut effects,
                );
            }

            // Search & Command-line
            ':' => {
                self.pending.clear();
                self.last_visual_lines = None;
                self.last_visual_byte_range = None;
                self.command_input.reset("");
                self.reset_ex_completion();
                self.mode = VimMode::CommandLine;
                effects.push(VimEffect::ModeChanged(VimMode::CommandLine));
            }
            '/' => {
                self.pending.clear();
                self.search_origin_cursor = buffer.cursor();
                self.search_match_counter = None;
                self.command_input.reset("");
                self.mode = VimMode::Search(SearchDirection::Forward);
                effects.push(VimEffect::ModeChanged(self.mode));
            }
            '?' => {
                self.pending.clear();
                self.search_origin_cursor = buffer.cursor();
                self.search_match_counter = None;
                self.command_input.reset("");
                self.mode = VimMode::Search(SearchDirection::Backward);
                effects.push(VimEffect::ModeChanged(self.mode));
            }
            'n' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.repeat_search(false, count, buffer, &mut effects);
            }
            'N' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.repeat_search(true, count, buffer, &mut effects);
            }
            '*' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.search_word_under_cursor(
                    SearchDirection::Forward,
                    count,
                    buffer,
                    &mut effects,
                );
            }
            '#' => {
                let count = self.pending.effective_count();
                self.pending.clear();
                self.search_word_under_cursor(
                    SearchDirection::Backward,
                    count,
                    buffer,
                    &mut effects,
                );
            }
            _ => {
                self.pending.clear();
            }
        }

        effects
    }

    fn handle_normal_g_prefix(
        &mut self,
        ch: char,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
        effects: &mut Vec<VimEffect>,
    ) {
        match ch {
            'g' => {
                let explicit = self.pending.has_explicit_count();
                self.dispatch_normal_motion(
                    Motion::DocStart {
                        explicit_line: explicit,
                    },
                    buffer,
                    layout,
                    effects,
                );
            }
            'j' => self.dispatch_normal_motion(
                Motion::Down {
                    visual: !self.config.visual_line_motions,
                },
                buffer,
                layout,
                effects,
            ),
            'k' => self.dispatch_normal_motion(
                Motion::Up {
                    visual: !self.config.visual_line_motions,
                },
                buffer,
                layout,
                effects,
            ),
            '_' => self.dispatch_normal_motion(Motion::LastNonBlank, buffer, layout, effects),
            'e' => self.dispatch_normal_motion(Motion::WordEndBackward, buffer, layout, effects),
            'E' => self.dispatch_normal_motion(Motion::BigWordEndBackward, buffer, layout, effects),
            'J' if self.pending.operator.is_none() => {
                let count = self.pending.effective_count();
                self.pending.clear();
                join_lines(buffer, count, true);
                self.last_change = Some(RepeatableChange::JoinLines {
                    count,
                    preserve_spaces: true,
                });
                effects.push(VimEffect::BufferChanged);
            }
            'u' => {
                if self.pending.operator == Some(Operator::Lowercase) {
                    let count = self.pending.effective_count();
                    let reg = self.pending.register;
                    self.pending.clear();
                    self.apply_operator_lines(Operator::Lowercase, count, reg, buffer, effects);
                } else if self.pending.operator.is_none() {
                    self.pending.operator = Some(Operator::Lowercase);
                } else {
                    self.pending.clear();
                }
            }
            'U' => {
                if self.pending.operator == Some(Operator::Uppercase) {
                    let count = self.pending.effective_count();
                    let reg = self.pending.register;
                    self.pending.clear();
                    self.apply_operator_lines(Operator::Uppercase, count, reg, buffer, effects);
                } else if self.pending.operator.is_none() {
                    self.pending.operator = Some(Operator::Uppercase);
                } else {
                    self.pending.clear();
                }
            }
            '~' => {
                if self.pending.operator == Some(Operator::ToggleCase) {
                    let count = self.pending.effective_count();
                    let reg = self.pending.register;
                    self.pending.clear();
                    self.apply_operator_lines(Operator::ToggleCase, count, reg, buffer, effects);
                } else if self.pending.operator.is_none() {
                    self.pending.operator = Some(Operator::ToggleCase);
                } else {
                    self.pending.clear();
                }
            }
            'q' => {
                if self.pending.operator == Some(Operator::Reflow) {
                    let count = self.pending.effective_count();
                    let reg = self.pending.register;
                    self.pending.clear();
                    self.apply_operator_lines(Operator::Reflow, count, reg, buffer, effects);
                } else if self.pending.operator.is_none() {
                    self.pending.operator = Some(Operator::Reflow);
                } else {
                    self.pending.clear();
                }
            }
            _ => {
                self.pending.clear();
            }
        }
    }

    fn dispatch_normal_motion(
        &mut self,
        motion: Motion,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
        effects: &mut Vec<VimEffect>,
    ) {
        let count = self.pending.effective_count();
        let op_opt = self.pending.operator;
        let reg = self.pending.register;
        self.pending.clear();

        let start = clamp_normal_cursor(buffer, buffer.cursor());
        let for_operator = op_opt.is_some();
        let for_change = op_opt == Some(Operator::Change);

        let outcome = resolve_motion(
            buffer,
            start,
            motion,
            count,
            for_operator,
            for_change,
            self.desired_col,
            self.desired_x,
            layout,
        );

        if outcome.failed {
            return;
        }

        if let Some(op) = op_opt {
            let (range, linewise) = motion_byte_range(buffer, start, outcome);
            let res = apply_operator(
                buffer,
                &mut self.registers,
                op,
                range,
                linewise,
                reg,
                self.config.indent_width,
                self.config.reflow_width,
            );
            if let Some(clip) = res.clipboard_write {
                effects.push(VimEffect::WriteClipboard(clip));
            }
            if op.modifies_buffer() {
                effects.push(VimEffect::BufferChanged);
            }
            self.desired_col = Some(byte_offset_to_char_col(buffer, res.cursor));
            self.desired_x = None;

            if res.enter_insert {
                self.active_insert = Some(ActiveInsertRecord::ChangeMotion {
                    motion,
                    count,
                    reg,
                    events: Vec::new(),
                });
                self.mode = VimMode::Insert;
                effects.push(VimEffect::ModeChanged(VimMode::Insert));
            } else if op.modifies_buffer() {
                self.last_change = Some(RepeatableChange::OperatorMotion {
                    op,
                    motion,
                    count,
                    reg,
                });
            }
        } else {
            buffer.set_cursor(outcome.target);
            self.desired_col = outcome.desired_col;
            self.desired_x = outcome.desired_x;
        }
    }

    fn apply_operator_lines(
        &mut self,
        op: Operator,
        count: usize,
        reg: Option<char>,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let cur_line = buffer.byte_to_line(buffer.cursor());
        let last_line = (cur_line + count.max(1) - 1).min(buffer.len_lines().saturating_sub(1));
        let start = buffer.line_byte_range(cur_line).start;
        let end = buffer.line_byte_range(last_line).end;

        let res = apply_operator(
            buffer,
            &mut self.registers,
            op,
            start..end,
            true,
            reg,
            self.config.indent_width,
            self.config.reflow_width,
        );
        if let Some(clip) = res.clipboard_write {
            effects.push(VimEffect::WriteClipboard(clip));
        }
        if op.modifies_buffer() {
            effects.push(VimEffect::BufferChanged);
        }
        self.desired_col = Some(byte_offset_to_char_col(buffer, res.cursor));
        self.desired_x = None;

        if res.enter_insert {
            self.active_insert = Some(ActiveInsertRecord::ChangeLine {
                count,
                reg,
                events: Vec::new(),
            });
            self.mode = VimMode::Insert;
            effects.push(VimEffect::ModeChanged(VimMode::Insert));
        } else if op.modifies_buffer() {
            self.last_change = Some(RepeatableChange::OperatorLine { op, count, reg });
        }
    }

    fn apply_operator_text_object(
        &mut self,
        op: Operator,
        obj: TextObject,
        count: usize,
        reg: Option<char>,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let Some(resolved) = resolve_text_object(buffer, buffer.cursor(), obj, count) else {
            return;
        };
        let res = apply_operator(
            buffer,
            &mut self.registers,
            op,
            resolved.range,
            resolved.linewise,
            reg,
            self.config.indent_width,
            self.config.reflow_width,
        );
        if let Some(clip) = res.clipboard_write {
            effects.push(VimEffect::WriteClipboard(clip));
        }
        if op.modifies_buffer() {
            effects.push(VimEffect::BufferChanged);
        }
        self.desired_col = Some(byte_offset_to_char_col(buffer, res.cursor));
        self.desired_x = None;

        if res.enter_insert {
            self.active_insert = Some(ActiveInsertRecord::ChangeTextObject {
                obj,
                count,
                reg,
                events: Vec::new(),
            });
            self.mode = VimMode::Insert;
            effects.push(VimEffect::ModeChanged(VimMode::Insert));
        } else if op.modifies_buffer() {
            self.last_change = Some(RepeatableChange::OperatorTextObject {
                op,
                obj,
                count,
                reg,
            });
        }
    }

    fn delete_chars(
        &mut self,
        forward: bool,
        count: usize,
        reg: Option<char>,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let cur = clamp_normal_cursor(buffer, buffer.cursor());
        let line = buffer.byte_to_line(cur);
        let content = buffer.line_content_byte_range(line);
        if content.is_empty() {
            return;
        }
        let range = if forward {
            let mut end = cur;
            for _ in 0..count.max(1) {
                if end >= content.end {
                    break;
                }
                end = buffer.next_char_boundary(end);
            }
            cur..end
        } else {
            let mut start = cur;
            for _ in 0..count.max(1) {
                if start <= content.start {
                    break;
                }
                start = buffer.prev_char_boundary(start);
            }
            start..cur
        };

        if range.is_empty() {
            return;
        }
        let res = apply_operator(
            buffer,
            &mut self.registers,
            Operator::Delete,
            range,
            false,
            reg,
            self.config.indent_width,
            self.config.reflow_width,
        );
        if let Some(clip) = res.clipboard_write {
            effects.push(VimEffect::WriteClipboard(clip));
        }
        effects.push(VimEffect::BufferChanged);
        self.desired_col = Some(byte_offset_to_char_col(buffer, res.cursor));
        self.desired_x = None;
    }

    fn substitute_chars(
        &mut self,
        count: usize,
        reg: Option<char>,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let cur = clamp_normal_cursor(buffer, buffer.cursor());
        let line = buffer.byte_to_line(cur);
        let content = buffer.line_content_byte_range(line);
        let mut end = cur;
        for _ in 0..count.max(1) {
            if end >= content.end {
                break;
            }
            end = buffer.next_char_boundary(end);
        }
        let res = apply_operator(
            buffer,
            &mut self.registers,
            Operator::Change,
            cur..end,
            false,
            reg,
            self.config.indent_width,
            self.config.reflow_width,
        );
        if let Some(clip) = res.clipboard_write {
            effects.push(VimEffect::WriteClipboard(clip));
        }
        effects.push(VimEffect::BufferChanged);
        self.active_insert = Some(ActiveInsertRecord::SubstituteChar {
            count,
            reg,
            events: Vec::new(),
        });
        self.mode = VimMode::Insert;
        effects.push(VimEffect::ModeChanged(VimMode::Insert));
    }

    fn delete_to_eol(
        &mut self,
        count: usize,
        reg: Option<char>,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let cur = clamp_normal_cursor(buffer, buffer.cursor());
        let cur_line = buffer.byte_to_line(cur);
        let target_line = (cur_line + count.max(1) - 1).min(buffer.len_lines().saturating_sub(1));
        let end = buffer.line_content_byte_range(target_line).end;
        if cur >= end {
            return;
        }
        let res = apply_operator(
            buffer,
            &mut self.registers,
            Operator::Delete,
            cur..end,
            false,
            reg,
            self.config.indent_width,
            self.config.reflow_width,
        );
        if let Some(clip) = res.clipboard_write {
            effects.push(VimEffect::WriteClipboard(clip));
        }
        effects.push(VimEffect::BufferChanged);
        self.desired_col = Some(byte_offset_to_char_col(buffer, res.cursor));
        self.desired_x = None;
    }

    fn change_to_eol(
        &mut self,
        count: usize,
        reg: Option<char>,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let cur = clamp_normal_cursor(buffer, buffer.cursor());
        let cur_line = buffer.byte_to_line(cur);
        let target_line = (cur_line + count.max(1) - 1).min(buffer.len_lines().saturating_sub(1));
        let end = buffer.line_content_byte_range(target_line).end;
        let res = apply_operator(
            buffer,
            &mut self.registers,
            Operator::Change,
            cur..end,
            false,
            reg,
            self.config.indent_width,
            self.config.reflow_width,
        );
        if let Some(clip) = res.clipboard_write {
            effects.push(VimEffect::WriteClipboard(clip));
        }
        effects.push(VimEffect::BufferChanged);
        self.active_insert = Some(ActiveInsertRecord::ChangeToEol {
            count,
            reg,
            events: Vec::new(),
        });
        self.mode = VimMode::Insert;
        effects.push(VimEffect::ModeChanged(VimMode::Insert));
    }

    fn toggle_case_chars(
        &mut self,
        count: usize,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let cur = clamp_normal_cursor(buffer, buffer.cursor());
        let line = buffer.byte_to_line(cur);
        let content = buffer.line_content_byte_range(line);
        if content.is_empty() {
            return;
        }
        let mut end = cur;
        for _ in 0..count.max(1) {
            if end >= content.end {
                break;
            }
            end = buffer.next_char_boundary(end);
        }
        if cur < end {
            apply_operator(
                buffer,
                &mut self.registers,
                Operator::ToggleCase,
                cur..end,
                false,
                None,
                self.config.indent_width,
                self.config.reflow_width,
            );
            let next_cur = clamp_normal_cursor(buffer, end);
            buffer.set_cursor(next_cur);
            self.desired_col = Some(byte_offset_to_char_col(buffer, next_cur));
            self.desired_x = None;
            effects.push(VimEffect::BufferChanged);
        }
    }

    /// Toggle Markdown task list checkboxes (`[ ]` <-> `[x]`) on `count` lines starting at
    /// the cursor's current line. Returns `true` if at least one checkbox was toggled.
    fn toggle_checklist_lines(&self, count: usize, buffer: &mut TextBuffer) -> bool {
        let line_count = buffer.len_lines();
        if line_count == 0 {
            return false;
        }
        let start_line = buffer.byte_to_line(buffer.cursor());
        let end_line = start_line.saturating_add(count.max(1)).min(line_count);
        let mut targets: Vec<(usize, &'static str)> = Vec::new();

        for line_idx in start_line..end_line {
            let content_range = buffer.line_content_byte_range(line_idx);
            let line_str = buffer.slice_bytes(content_range.clone());
            if let Some((bracket_range, checked)) =
                crate::markdown::find_task_checkbox_in_line(&line_str)
            {
                let check_byte = content_range.start + bracket_range.start + 1;
                let replacement = if checked { " " } else { "x" };
                targets.push((check_byte, replacement));
            }
        }

        if targets.is_empty() {
            return false;
        }

        let saved_sel = buffer.selection();
        buffer.begin_edit_group();
        for (check_byte, replacement) in targets {
            buffer.replace_range(check_byte..check_byte + 1, replacement);
        }
        buffer.set_selection(saved_sel);
        buffer.end_edit_group();
        true
    }

    fn scroll_move_vertical(
        &mut self,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
        delta: isize,
    ) {
        let cur = clamp_normal_cursor(buffer, buffer.cursor());
        let (target, new_x) = layout.move_visual_lines(buffer, cur, delta, self.desired_x);
        let target = clamp_normal_cursor(buffer, target);
        buffer.set_cursor(target);
        self.desired_col = Some(byte_offset_to_char_col(buffer, target));
        self.desired_x = Some(new_x);
    }

    // -------------------------------------------------------------------------
    // Insert Mode & Dot-Repeat Recording
    // -------------------------------------------------------------------------

    fn begin_insert(
        &mut self,
        entry: InsertEntry,
        count: usize,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        buffer.end_edit_group();
        buffer.begin_edit_group();

        let cur = clamp_normal_cursor(buffer, buffer.cursor());
        let line = buffer.byte_to_line(cur);
        let content = buffer.line_content_byte_range(line);

        match entry {
            InsertEntry::BeforeCursor => {
                buffer.set_cursor(cur);
            }
            InsertEntry::AfterCursor => {
                let pos = if cur < content.end {
                    buffer.next_char_boundary(cur)
                } else {
                    content.end
                };
                buffer.set_cursor(pos);
            }
            InsertEntry::LineStartNonBlank => {
                let pos = first_non_blank_on_line(buffer, line);
                buffer.set_cursor(pos);
            }
            InsertEntry::LineEnd => {
                buffer.set_cursor(content.end);
            }
            InsertEntry::OpenBelow => {
                let line_text = buffer.line_text(line);
                let indent: String = line_text
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();
                let insert_str = format!("\n{indent}");
                buffer.replace_range(content.end..content.end, &insert_str);
                effects.push(VimEffect::BufferChanged);
            }
            InsertEntry::OpenAbove => {
                let line_text = buffer.line_text(line);
                let indent: String = line_text
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();
                let insert_str = format!("{indent}\n");
                buffer.replace_range(content.start..content.start, &insert_str);
                buffer.set_cursor(content.start + indent.len());
                effects.push(VimEffect::BufferChanged);
            }
        }

        self.active_insert = Some(ActiveInsertRecord::Plain {
            entry,
            count: count.max(1),
            events: Vec::new(),
        });
        self.mode = VimMode::Insert;
        effects.push(VimEffect::ModeChanged(VimMode::Insert));
    }

    fn handle_insert(&mut self, key: KeyInput, buffer: &mut TextBuffer) -> Vec<VimEffect> {
        let mut effects = Vec::new();

        // Exit Insert mode: Escape, Ctrl+[, or Ctrl+C.
        if key.code == KeyCode::Escape
            || (key.modifiers.ctrl && matches!(key.code, KeyCode::Char('[') | KeyCode::Char('c')))
        {
            self.finish_insert_session(buffer, &mut effects);
            self.mode = VimMode::Normal;
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
            return effects;
        }

        // Ctrl editing helpers in Insert mode (`Ctrl+W` delete word, `Ctrl+U` delete to line start, `Ctrl+H` backspace).
        if key.modifiers.ctrl {
            if let KeyCode::Char(ch) = key.code {
                match ch.to_ascii_lowercase() {
                    'h' => {
                        buffer.backspace();
                        if let Some(rec) = self.active_insert.as_mut() {
                            rec.push_event(InsertEvent::Backspace);
                        }
                        effects.push(VimEffect::BufferChanged);
                    }
                    'w' => {
                        let cur = buffer.cursor();
                        let line = buffer.byte_to_line(cur);
                        let line_start = buffer.line_content_byte_range(line).start;
                        if cur > line_start {
                            let mut pos = cur;
                            while pos > line_start {
                                let prev = buffer.prev_char_boundary(pos);
                                let c = buffer.slice_bytes(prev..pos).chars().next().unwrap_or(' ');
                                if c.is_whitespace() {
                                    pos = prev;
                                } else {
                                    break;
                                }
                            }
                            while pos > line_start {
                                let prev = buffer.prev_char_boundary(pos);
                                let c = buffer.slice_bytes(prev..pos).chars().next().unwrap_or(' ');
                                if c.is_alphanumeric() || c == '_' {
                                    pos = prev;
                                } else {
                                    break;
                                }
                            }
                            if pos == cur {
                                pos = buffer.prev_char_boundary(cur);
                            }
                            buffer.replace_range(pos..cur, "");
                            effects.push(VimEffect::BufferChanged);
                        }
                    }
                    'u' => {
                        let cur = buffer.cursor();
                        let line = buffer.byte_to_line(cur);
                        let line_start = buffer.line_content_byte_range(line).start;
                        if cur > line_start {
                            buffer.replace_range(line_start..cur, "");
                            effects.push(VimEffect::BufferChanged);
                        }
                    }
                    _ => {}
                }
            }
            return effects;
        }

        match key.code {
            KeyCode::Char(ch) => {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                buffer.insert_at_selection(s);
                if let Some(rec) = self.active_insert.as_mut() {
                    rec.push_event(InsertEvent::Text(s.to_string()));
                }
                effects.push(VimEffect::BufferChanged);
            }
            KeyCode::Enter => {
                buffer.insert_at_selection("\n");
                if let Some(rec) = self.active_insert.as_mut() {
                    rec.push_event(InsertEvent::Text("\n".to_string()));
                }
                effects.push(VimEffect::BufferChanged);
            }
            KeyCode::Tab => {
                let spaces = " ".repeat(self.config.indent_width.max(1));
                buffer.insert_at_selection(&spaces);
                if let Some(rec) = self.active_insert.as_mut() {
                    rec.push_event(InsertEvent::Text(spaces));
                }
                effects.push(VimEffect::BufferChanged);
            }
            KeyCode::Backspace => {
                buffer.backspace();
                if let Some(rec) = self.active_insert.as_mut() {
                    rec.push_event(InsertEvent::Backspace);
                }
                effects.push(VimEffect::BufferChanged);
            }
            KeyCode::Delete => {
                buffer.delete_forward();
                if let Some(rec) = self.active_insert.as_mut() {
                    rec.push_event(InsertEvent::Delete);
                }
                effects.push(VimEffect::BufferChanged);
            }
            KeyCode::Left => {
                if key.modifiers.alt {
                    buffer.move_word_left(key.modifiers.shift);
                } else {
                    buffer.move_left(key.modifiers.shift);
                }
            }
            KeyCode::Right => {
                if key.modifiers.alt {
                    buffer.move_word_right(key.modifiers.shift);
                } else {
                    buffer.move_right(key.modifiers.shift);
                }
            }
            KeyCode::Home => buffer.move_line_start(key.modifiers.shift),
            KeyCode::End => buffer.move_line_end(key.modifiers.shift),
            _ => {}
        }

        effects
    }

    fn finish_insert_session(&mut self, buffer: &mut TextBuffer, effects: &mut Vec<VimEffect>) {
        if let Some(record) = self.active_insert.take() {
            match record {
                ActiveInsertRecord::Plain {
                    entry,
                    count,
                    events,
                } => {
                    // Repeat inserted events `count - 1` additional times if user typed e.g. `3iabc<Esc>`.
                    if count > 1 && !events.is_empty() {
                        for _ in 1..count {
                            if matches!(entry, InsertEntry::OpenBelow | InsertEntry::OpenAbove) {
                                buffer.insert_at_selection("\n");
                            }
                            replay_insert_events(buffer, &events);
                        }
                        effects.push(VimEffect::BufferChanged);
                    }
                    self.last_change = Some(RepeatableChange::InsertSession {
                        entry,
                        count,
                        events,
                    });
                }
                ActiveInsertRecord::ChangeMotion {
                    motion,
                    count,
                    reg,
                    events,
                } => {
                    self.last_change = Some(RepeatableChange::ChangeMotion {
                        motion,
                        count,
                        reg,
                        events,
                    });
                }
                ActiveInsertRecord::ChangeLine { count, reg, events } => {
                    self.last_change = Some(RepeatableChange::ChangeLine { count, reg, events });
                }
                ActiveInsertRecord::ChangeTextObject {
                    obj,
                    count,
                    reg,
                    events,
                } => {
                    self.last_change = Some(RepeatableChange::ChangeTextObject {
                        obj,
                        count,
                        reg,
                        events,
                    });
                }
                ActiveInsertRecord::SubstituteChar { count, reg, events } => {
                    self.last_change =
                        Some(RepeatableChange::SubstituteChar { count, reg, events });
                }
                ActiveInsertRecord::ChangeToEol { count, reg, events } => {
                    self.last_change = Some(RepeatableChange::ChangeToEol { count, reg, events });
                }
                ActiveInsertRecord::VisualBlockInsert {
                    rect,
                    append,
                    inserted,
                } => {
                    if !inserted.is_empty() {
                        replicate_visual_block_insert(buffer, rect, &inserted, append);
                        effects.push(VimEffect::BufferChanged);
                        self.last_change = Some(RepeatableChange::VisualBlockInsert {
                            height: rect.end_line - rect.start_line + 1,
                            append,
                            inserted,
                        });
                    }
                    let start_pos =
                        line_char_col_to_byte(buffer, rect.start_line, rect.start_col, true);
                    buffer.end_edit_group();
                    buffer.set_cursor(start_pos);
                    self.desired_col = Some(byte_offset_to_char_col(buffer, start_pos));
                    self.desired_x = None;
                    return;
                }
            }
        }

        buffer.end_edit_group();

        // Exiting Insert mode steps cursor 1 char left on the current line (classic Vim rule).
        let cur = buffer.cursor();
        let line = buffer.byte_to_line(cur);
        let content = buffer.line_content_byte_range(line);
        let next_pos = if cur > content.start {
            buffer.prev_char_boundary(cur)
        } else {
            content.start
        };
        let clamped = clamp_normal_cursor(buffer, next_pos);
        buffer.set_cursor(clamped);
        self.desired_col = Some(byte_offset_to_char_col(buffer, clamped));
        self.desired_x = None;
    }

    // -------------------------------------------------------------------------
    // Replace Mode (`R`)
    // -------------------------------------------------------------------------

    fn handle_replace(&mut self, key: KeyInput, buffer: &mut TextBuffer) -> Vec<VimEffect> {
        let mut effects = Vec::new();
        if key.code == KeyCode::Escape
            || (key.modifiers.ctrl && matches!(key.code, KeyCode::Char('[') | KeyCode::Char('c')))
        {
            self.finish_replace_session(buffer);
            self.mode = VimMode::Normal;
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
            return effects;
        }

        match key.code {
            KeyCode::Char(ch) if !key.modifiers.ctrl => {
                let cur = buffer.cursor();
                let line = buffer.byte_to_line(cur);
                let content = buffer.line_content_byte_range(line);
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                if cur < content.end {
                    let next = buffer.next_char_boundary(cur);
                    let old_ch = buffer.slice_bytes(cur..next).chars().next();
                    buffer.replace_range(cur..next, s);
                    self.replace_history.push(ReplaceStep {
                        offset: cur,
                        overwritten: old_ch,
                        inserted_len: s.len(),
                    });
                } else {
                    buffer.replace_range(cur..cur, s);
                    self.replace_history.push(ReplaceStep {
                        offset: cur,
                        overwritten: None,
                        inserted_len: s.len(),
                    });
                }
                self.replace_typed.push(ch);
                effects.push(VimEffect::BufferChanged);
            }
            KeyCode::Enter => {
                let cur = buffer.cursor();
                buffer.replace_range(cur..cur, "\n");
                self.replace_history.push(ReplaceStep {
                    offset: cur,
                    overwritten: None,
                    inserted_len: 1,
                });
                self.replace_typed.push('\n');
                effects.push(VimEffect::BufferChanged);
            }
            KeyCode::Backspace => {
                if let Some(step) = self.replace_history.pop() {
                    let end = (step.offset + step.inserted_len).min(buffer.len_bytes());
                    if let Some(old_ch) = step.overwritten {
                        let mut buf = [0u8; 4];
                        let s = old_ch.encode_utf8(&mut buf);
                        buffer.replace_range(step.offset..end, s);
                    } else {
                        buffer.replace_range(step.offset..end, "");
                    }
                    buffer.set_cursor(step.offset);
                    self.replace_typed.pop();
                    effects.push(VimEffect::BufferChanged);
                } else {
                    buffer.move_left(false);
                }
            }
            _ => {}
        }

        effects
    }

    fn finish_replace_session(&mut self, buffer: &mut TextBuffer) {
        if !self.replace_typed.is_empty() {
            self.last_change = Some(RepeatableChange::ReplaceModeSession {
                typed: std::mem::take(&mut self.replace_typed),
            });
        }
        self.replace_history.clear();
        buffer.end_edit_group();
        let cur = buffer.cursor();
        let line = buffer.byte_to_line(cur);
        let content = buffer.line_content_byte_range(line);
        let next = if cur > content.start {
            buffer.prev_char_boundary(cur)
        } else {
            content.start
        };
        let clamped = clamp_normal_cursor(buffer, next);
        buffer.set_cursor(clamped);
    }

    // -------------------------------------------------------------------------
    // Visual Mode (`v`, `V`, `Ctrl+V`)
    // -------------------------------------------------------------------------

    fn visual_char_or_line_range(
        &self,
        buffer: &TextBuffer,
        kind: VisualKind,
    ) -> (Range<usize>, bool) {
        let anchor = buffer.clamp_to_char_boundary(self.visual_anchor);
        let head = clamp_normal_cursor(buffer, buffer.cursor());
        match kind {
            VisualKind::Line => {
                let l1 = buffer.byte_to_line(anchor);
                let l2 = buffer.byte_to_line(head);
                let start = buffer.line_byte_range(l1.min(l2)).start;
                let end = buffer.line_byte_range(l1.max(l2)).end;
                (start..end, true)
            }
            VisualKind::Char | VisualKind::Block => {
                let (lo, hi) = if anchor <= head {
                    (anchor, head)
                } else {
                    (head, anchor)
                };
                let hi_line = buffer.byte_to_line(hi);
                let hi_content = buffer.line_content_byte_range(hi_line);
                let end = if hi < hi_content.end {
                    buffer.next_char_boundary(hi)
                } else {
                    hi
                };
                (lo..end.max(lo), false)
            }
        }
    }

    fn handle_visual(
        &mut self,
        kind: VisualKind,
        key: KeyInput,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
        system_clipboard: Option<&str>,
    ) -> Vec<VimEffect> {
        let mut effects = Vec::new();

        if key.code == KeyCode::Escape
            || (key.modifiers.ctrl && matches!(key.code, KeyCode::Char('[') | KeyCode::Char('c')))
        {
            self.pending.clear();
            self.mode = VimMode::Normal;
            let cur = clamp_normal_cursor(buffer, buffer.cursor());
            buffer.set_cursor(cur);
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
            return effects;
        }

        if key.modifiers.ctrl {
            if let KeyCode::Char(c) = key.code {
                match c.to_ascii_lowercase() {
                    'v' => {
                        self.pending.clear();
                        if kind == VisualKind::Block {
                            self.mode = VimMode::Normal;
                        } else {
                            self.mode = VimMode::Visual(VisualKind::Block);
                        }
                        effects.push(VimEffect::ModeChanged(self.mode));
                        return effects;
                    }
                    'd' => {
                        let rows = (layout.viewport_rows() / 2).max(1) as isize;
                        self.scroll_move_vertical(buffer, layout, rows);
                        effects.push(VimEffect::Scroll(ScrollCommand::HalfPageDown));
                        return effects;
                    }
                    'u' => {
                        let rows = (layout.viewport_rows() / 2).max(1) as isize;
                        self.scroll_move_vertical(buffer, layout, -rows);
                        effects.push(VimEffect::Scroll(ScrollCommand::HalfPageUp));
                        return effects;
                    }
                    _ => return effects,
                }
            }
            return effects;
        }

        let ch = match key.code {
            KeyCode::Char(c) => c,
            KeyCode::Left => {
                let motion = if key.modifiers.alt {
                    Motion::WordBackward
                } else {
                    Motion::Left
                };
                self.move_visual_cursor(kind, motion, buffer, layout);
                return effects;
            }
            KeyCode::Right => {
                let motion = if key.modifiers.alt {
                    Motion::WordEnd
                } else {
                    Motion::Right
                };
                self.move_visual_cursor(kind, motion, buffer, layout);
                return effects;
            }
            KeyCode::Down => {
                self.move_visual_cursor(
                    kind,
                    Motion::Down {
                        visual: kind == VisualKind::Char && self.config.visual_line_motions,
                    },
                    buffer,
                    layout,
                );
                return effects;
            }
            KeyCode::Up => {
                self.move_visual_cursor(
                    kind,
                    Motion::Up {
                        visual: kind == VisualKind::Char && self.config.visual_line_motions,
                    },
                    buffer,
                    layout,
                );
                return effects;
            }
            _ => return effects,
        };

        if self.pending.awaiting_register {
            self.pending.awaiting_register = false;
            if is_valid_register(ch) {
                self.pending.register = Some(ch);
            } else {
                self.pending.clear();
            }
            return effects;
        }

        match self.pending.prefix {
            PendingPrefix::ReplaceChar => {
                self.pending.clear();
                if kind == VisualKind::Block {
                    let rect =
                        VisualBlockRect::from_offsets(buffer, self.visual_anchor, buffer.cursor());
                    replace_visual_block(buffer, rect, ch);
                } else {
                    let (range, _) = self.visual_char_or_line_range(buffer, kind);
                    let orig = buffer.slice_bytes(range.clone());
                    let repl: String = orig
                        .chars()
                        .map(|c| if c == '\n' { '\n' } else { ch })
                        .collect();
                    buffer.end_edit_group();
                    buffer.replace_range(range.clone(), &repl);
                    buffer.set_cursor(clamp_normal_cursor(buffer, range.start));
                }
                self.mode = VimMode::Normal;
                effects.push(VimEffect::BufferChanged);
                effects.push(VimEffect::ModeChanged(VimMode::Normal));
                return effects;
            }
            PendingPrefix::CharSearch(ck) => {
                self.pending.prefix = PendingPrefix::None;
                self.last_char_search = Some(LastCharSearch { kind: ck, ch });
                self.move_visual_cursor(
                    kind,
                    Motion::CharSearch {
                        kind: ck,
                        ch,
                        is_repeat: false,
                    },
                    buffer,
                    layout,
                );
                return effects;
            }
            PendingPrefix::TextObject(scope) => {
                self.pending.prefix = PendingPrefix::None;
                let count = self.pending.effective_count();
                self.pending.clear();
                if let Some(obj) = TextObject::from_char(scope, ch)
                    && let Some(resolved) = resolve_text_object(buffer, buffer.cursor(), obj, count)
                    && !resolved.range.is_empty()
                {
                    self.visual_anchor = resolved.range.start;
                    let end_pos = buffer.prev_char_boundary(resolved.range.end);
                    buffer.set_cursor(clamp_normal_cursor(buffer, end_pos));
                    if resolved.linewise {
                        self.mode = VimMode::Visual(VisualKind::Line);
                    }
                }
                return effects;
            }
            PendingPrefix::G => {
                self.pending.prefix = PendingPrefix::None;
                match ch {
                    'g' => {
                        let explicit = self.pending.has_explicit_count();
                        self.move_visual_cursor(
                            kind,
                            Motion::DocStart {
                                explicit_line: explicit,
                            },
                            buffer,
                            layout,
                        );
                    }
                    'j' => self.move_visual_cursor(
                        kind,
                        Motion::Down {
                            visual: kind == VisualKind::Char && !self.config.visual_line_motions,
                        },
                        buffer,
                        layout,
                    ),
                    'k' => self.move_visual_cursor(
                        kind,
                        Motion::Up {
                            visual: kind == VisualKind::Char && !self.config.visual_line_motions,
                        },
                        buffer,
                        layout,
                    ),
                    '_' => self.move_visual_cursor(kind, Motion::LastNonBlank, buffer, layout),
                    'e' => self.move_visual_cursor(kind, Motion::WordEndBackward, buffer, layout),
                    'E' => {
                        self.move_visual_cursor(kind, Motion::BigWordEndBackward, buffer, layout)
                    }
                    'q' => self.apply_visual_op(kind, Operator::Reflow, buffer, &mut effects),
                    'u' => self.apply_visual_op(kind, Operator::Lowercase, buffer, &mut effects),
                    'U' => self.apply_visual_op(kind, Operator::Uppercase, buffer, &mut effects),
                    '~' => self.apply_visual_op(kind, Operator::ToggleCase, buffer, &mut effects),
                    _ => self.pending.clear(),
                }
                return effects;
            }
            PendingPrefix::Z => {
                self.pending.clear();
                match ch {
                    'z' => effects.push(VimEffect::Scroll(ScrollCommand::CenterCursor)),
                    't' => effects.push(VimEffect::Scroll(ScrollCommand::CursorToTop)),
                    'b' => effects.push(VimEffect::Scroll(ScrollCommand::CursorToBottom)),
                    _ => {}
                }
                return effects;
            }
            _ => {}
        }

        if ch == '"' {
            self.pending.awaiting_register = true;
            return effects;
        }

        if ch.is_ascii_digit() {
            let digit = (ch as usize) - ('0' as usize);
            if digit != 0 || self.pending.count1.is_some() {
                self.pending.push_digit(digit);
                return effects;
            }
        }

        match ch {
            // Switch or exit visual kind
            'v' => {
                self.pending.clear();
                self.mode = if kind == VisualKind::Char {
                    VimMode::Normal
                } else {
                    VimMode::Visual(VisualKind::Char)
                };
                effects.push(VimEffect::ModeChanged(self.mode));
            }
            'V' => {
                self.pending.clear();
                self.mode = if kind == VisualKind::Line {
                    VimMode::Normal
                } else {
                    VimMode::Visual(VisualKind::Line)
                };
                effects.push(VimEffect::ModeChanged(self.mode));
            }
            'o' | 'O' => {
                self.pending.clear();
                let old_head = buffer.cursor();
                let old_anchor = self.visual_anchor;
                self.visual_anchor = old_head;
                buffer.set_cursor(old_anchor);
            }

            // Text objects in Visual mode
            'i' => self.pending.prefix = PendingPrefix::TextObject(TextObjectScope::Inner),
            'a' => self.pending.prefix = PendingPrefix::TextObject(TextObjectScope::Around),

            // Visual Block `I` and `A`
            'I' if kind == VisualKind::Block => {
                let rect =
                    VisualBlockRect::from_offsets(buffer, self.visual_anchor, buffer.cursor());
                self.pending.clear();
                buffer.end_edit_group();
                buffer.begin_edit_group();
                let pos = line_char_col_to_byte(buffer, rect.start_line, rect.start_col, false);
                buffer.set_cursor(pos);
                self.active_insert = Some(ActiveInsertRecord::VisualBlockInsert {
                    rect,
                    append: false,
                    inserted: String::new(),
                });
                self.mode = VimMode::Insert;
                effects.push(VimEffect::ModeChanged(VimMode::Insert));
            }
            'A' if kind == VisualKind::Block => {
                let rect =
                    VisualBlockRect::from_offsets(buffer, self.visual_anchor, buffer.cursor());
                self.pending.clear();
                buffer.end_edit_group();
                buffer.begin_edit_group();
                let pos = line_char_col_to_byte(buffer, rect.start_line, rect.end_col + 1, false);
                buffer.set_cursor(pos);
                self.active_insert = Some(ActiveInsertRecord::VisualBlockInsert {
                    rect,
                    append: true,
                    inserted: String::new(),
                });
                self.mode = VimMode::Insert;
                effects.push(VimEffect::ModeChanged(VimMode::Insert));
            }

            // Prefixes
            'g' => self.pending.prefix = PendingPrefix::G,
            'z' => self.pending.prefix = PendingPrefix::Z,
            'f' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::FindForward),
            'F' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::FindBackward),
            't' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::TillForward),
            'T' => self.pending.prefix = PendingPrefix::CharSearch(CharSearchKind::TillBackward),
            'r' => self.pending.prefix = PendingPrefix::ReplaceChar,
            ';' => {
                if let Some(last) = self.last_char_search {
                    self.move_visual_cursor(
                        kind,
                        Motion::CharSearch {
                            kind: last.kind,
                            ch: last.ch,
                            is_repeat: true,
                        },
                        buffer,
                        layout,
                    );
                }
            }
            ',' => {
                if let Some(last) = self.last_char_search {
                    self.move_visual_cursor(
                        kind,
                        Motion::CharSearch {
                            kind: last.kind.reversed(),
                            ch: last.ch,
                            is_repeat: true,
                        },
                        buffer,
                        layout,
                    );
                }
            }

            // Motions
            'h' => {
                let motion = if key.modifiers.alt || key.modifiers.meta {
                    Motion::WordBackward
                } else {
                    Motion::Left
                };
                self.move_visual_cursor(kind, motion, buffer, layout);
            }
            'l' => {
                let motion = if key.modifiers.alt || key.modifiers.meta {
                    Motion::WordEnd
                } else {
                    Motion::Right
                };
                self.move_visual_cursor(kind, motion, buffer, layout);
            }
            ' ' => self.move_visual_cursor(kind, Motion::Right, buffer, layout),
            'j' => self.move_visual_cursor(
                kind,
                Motion::Down {
                    visual: kind == VisualKind::Char && self.config.visual_line_motions,
                },
                buffer,
                layout,
            ),
            'k' => self.move_visual_cursor(
                kind,
                Motion::Up {
                    visual: kind == VisualKind::Char && self.config.visual_line_motions,
                },
                buffer,
                layout,
            ),
            'w' => self.move_visual_cursor(kind, Motion::WordForward, buffer, layout),
            'b' => self.move_visual_cursor(kind, Motion::WordBackward, buffer, layout),
            'e' => self.move_visual_cursor(kind, Motion::WordEnd, buffer, layout),
            'W' => self.move_visual_cursor(kind, Motion::BigWordForward, buffer, layout),
            'B' => self.move_visual_cursor(kind, Motion::BigWordBackward, buffer, layout),
            'E' => self.move_visual_cursor(kind, Motion::BigWordEnd, buffer, layout),
            '0' => self.move_visual_cursor(kind, Motion::LineStart, buffer, layout),
            '^' => self.move_visual_cursor(kind, Motion::FirstNonBlank, buffer, layout),
            '$' => self.move_visual_cursor(kind, Motion::LineEnd, buffer, layout),
            'G' => {
                let explicit = self.pending.has_explicit_count();
                self.move_visual_cursor(
                    kind,
                    Motion::DocEnd {
                        explicit_line: explicit,
                    },
                    buffer,
                    layout,
                );
            }
            '%' => self.move_visual_cursor(kind, Motion::MatchingPair, buffer, layout),
            '{' => self.move_visual_cursor(kind, Motion::ParagraphBackward, buffer, layout),
            '}' => self.move_visual_cursor(kind, Motion::ParagraphForward, buffer, layout),
            '(' => self.move_visual_cursor(kind, Motion::SentenceBackward, buffer, layout),
            ')' => self.move_visual_cursor(kind, Motion::SentenceForward, buffer, layout),
            'H' => self.move_visual_cursor(kind, Motion::ViewportTop, buffer, layout),
            'M' => self.move_visual_cursor(kind, Motion::ViewportMiddle, buffer, layout),
            'L' => self.move_visual_cursor(kind, Motion::ViewportBottom, buffer, layout),

            // Operators on Visual selection
            'd' | 'x' => self.apply_visual_op(kind, Operator::Delete, buffer, &mut effects),
            'c' | 's' => self.apply_visual_op(kind, Operator::Change, buffer, &mut effects),
            'y' => self.apply_visual_op(kind, Operator::Yank, buffer, &mut effects),
            '>' => self.apply_visual_op(kind, Operator::Indent, buffer, &mut effects),
            '<' => self.apply_visual_op(kind, Operator::Outdent, buffer, &mut effects),
            '~' => self.apply_visual_op(kind, Operator::ToggleCase, buffer, &mut effects),
            'u' => self.apply_visual_op(kind, Operator::Lowercase, buffer, &mut effects),
            'U' => self.apply_visual_op(kind, Operator::Uppercase, buffer, &mut effects),
            'p' | 'P' => {
                let reg = self.pending.register;
                self.pending.clear();
                let to_paste = self.registers.read(reg, system_clipboard);
                if !to_paste.is_empty() {
                    let (range, linewise) = self.visual_char_or_line_range(buffer, kind);
                    let replaced = buffer.slice_bytes(range.clone());
                    let old_content = if linewise {
                        RegisterContent::linewise(replaced)
                    } else {
                        RegisterContent::charwise(replaced)
                    };
                    if ch == 'p'
                        && let Some(clip) = self.registers.write_delete(None, old_content)
                    {
                        effects.push(VimEffect::WriteClipboard(clip));
                    }
                    buffer.end_edit_group();
                    buffer.replace_range(range.clone(), &to_paste.text);
                    let cursor = clamp_normal_cursor(
                        buffer,
                        (range.start + to_paste.text.len()).saturating_sub(1),
                    );
                    buffer.set_cursor(cursor);
                    effects.push(VimEffect::BufferChanged);
                }
                self.mode = VimMode::Normal;
                effects.push(VimEffect::ModeChanged(VimMode::Normal));
            }
            ':' => {
                let l1 = buffer.byte_to_line(self.visual_anchor);
                let l2 = buffer.byte_to_line(buffer.cursor());
                self.last_visual_lines = Some((l1.min(l2), l1.max(l2)));
                self.last_visual_byte_range = self.active_visual_byte_range(buffer);
                self.pending.clear();
                self.command_input.reset("'<,'>");
                self.reset_ex_completion();
                self.mode = VimMode::CommandLine;
                effects.push(VimEffect::ModeChanged(VimMode::CommandLine));
            }
            _ => {
                self.pending.clear();
            }
        }

        effects
    }

    fn move_visual_cursor(
        &mut self,
        _kind: VisualKind,
        motion: Motion,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
    ) {
        let count = self.pending.effective_count();
        self.pending.clear();
        let start = clamp_normal_cursor(buffer, buffer.cursor());
        let outcome = resolve_motion(
            buffer,
            start,
            motion,
            count,
            false,
            false,
            self.desired_col,
            self.desired_x,
            layout,
        );
        if !outcome.failed {
            buffer.set_cursor(outcome.target);
            self.desired_col = outcome.desired_col;
            self.desired_x = outcome.desired_x;
        }
    }

    fn apply_visual_op(
        &mut self,
        kind: VisualKind,
        op: Operator,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let reg = self.pending.register;
        self.pending.clear();

        let res = if kind == VisualKind::Block {
            let rect = VisualBlockRect::from_offsets(buffer, self.visual_anchor, buffer.cursor());
            let r = apply_visual_block_operator(
                buffer,
                &mut self.registers,
                op,
                rect,
                reg,
                self.config.indent_width,
            );
            if r.enter_insert {
                self.active_insert = Some(ActiveInsertRecord::VisualBlockInsert {
                    rect,
                    append: false,
                    inserted: String::new(),
                });
            }
            r
        } else {
            let (range, linewise) = self.visual_char_or_line_range(buffer, kind);
            apply_operator(
                buffer,
                &mut self.registers,
                op,
                range,
                linewise,
                reg,
                self.config.indent_width,
                self.config.reflow_width,
            )
        };

        if let Some(clip) = res.clipboard_write {
            effects.push(VimEffect::WriteClipboard(clip));
        }
        if op.modifies_buffer() {
            effects.push(VimEffect::BufferChanged);
        }
        self.desired_col = Some(byte_offset_to_char_col(buffer, res.cursor));
        self.desired_x = None;

        if res.enter_insert {
            self.mode = VimMode::Insert;
            effects.push(VimEffect::ModeChanged(VimMode::Insert));
        } else {
            self.mode = VimMode::Normal;
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
        }
    }

    // -------------------------------------------------------------------------
    // Command-Line (`:`) Mode
    // -------------------------------------------------------------------------

    fn handle_command_line(&mut self, key: KeyInput, buffer: &mut TextBuffer) -> Vec<VimEffect> {
        let mut effects = Vec::new();
        if key.code == KeyCode::Escape
            || (key.modifiers.ctrl && matches!(key.code, KeyCode::Char('[') | KeyCode::Char('c')))
        {
            self.reset_ex_completion();
            self.mode = VimMode::Normal;
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
            return effects;
        }

        // Autocomplete cycling: Tab / Ctrl+N (next), Shift+Tab / Ctrl+P (prev), Ctrl+E (cancel).
        if (key.code == KeyCode::Tab && !key.modifiers.shift)
            || (key.modifiers.ctrl && key.code == KeyCode::Char('n'))
        {
            self.cycle_ex_completion(true);
            return effects;
        }
        if (key.code == KeyCode::Tab && key.modifiers.shift)
            || (key.modifiers.ctrl && key.code == KeyCode::Char('p'))
        {
            self.cycle_ex_completion(false);
            return effects;
        }
        if key.modifiers.ctrl && key.code == KeyCode::Char('e') {
            if let Some(seed) = self.ex_completion_seed.take() {
                self.command_input.text = seed;
                self.command_input.cursor_byte = self.command_input.text.len();
            }
            self.ex_completion_index = None;
            return effects;
        }

        match key.code {
            KeyCode::Enter => {
                let raw = self.command_input.text.trim().to_string();
                self.reset_ex_completion();
                self.mode = VimMode::Normal;
                if raw.is_empty() {
                    effects.push(VimEffect::ModeChanged(VimMode::Normal));
                    return effects;
                }
                if self.ex_history.last().map(String::as_str) != Some(raw.as_str()) {
                    self.ex_history.push(raw.clone());
                }
                match parse_ex_command(&raw) {
                    Ok(cmd) => self.execute_ex_command(cmd, buffer, &mut effects),
                    Err(msg) if !msg.is_empty() => {
                        effects.push(VimEffect::ModeChanged(VimMode::Normal));
                        effects.push(VimEffect::ShowStatus(StatusMessage::error(msg)));
                    }
                    Err(_) => {
                        effects.push(VimEffect::ModeChanged(VimMode::Normal));
                    }
                }
            }
            KeyCode::Backspace => {
                self.reset_ex_completion();
                if !self.command_input.backspace() {
                    self.mode = VimMode::Normal;
                    effects.push(VimEffect::ModeChanged(VimMode::Normal));
                }
            }
            KeyCode::Delete => {
                self.reset_ex_completion();
                self.command_input.delete_forward();
            }
            KeyCode::Left => {
                self.reset_ex_completion();
                self.command_input.move_left();
            }
            KeyCode::Right => {
                self.reset_ex_completion();
                self.command_input.move_right();
            }
            KeyCode::Home => {
                self.reset_ex_completion();
                self.command_input.cursor_byte = 0;
            }
            KeyCode::End => {
                self.reset_ex_completion();
                self.command_input.cursor_byte = self.command_input.text.len();
            }
            KeyCode::Up => {
                self.reset_ex_completion();
                self.command_input.history_prev(&self.ex_history);
            }
            KeyCode::Down => {
                self.reset_ex_completion();
                self.command_input.history_next(&self.ex_history);
            }
            KeyCode::Char(ch) if !key.modifiers.ctrl => {
                self.reset_ex_completion();
                let mut buf = [0u8; 4];
                self.command_input.insert_str(ch.encode_utf8(&mut buf));
            }
            _ => {}
        }

        effects
    }

    fn cycle_ex_completion(&mut self, forward: bool) {
        let seed = self
            .ex_completion_seed
            .get_or_insert_with(|| self.command_input.text.clone())
            .clone();
        let suggestions = suggest_ex_commands(&seed, &self.ex_completion_ctx);
        if suggestions.is_empty() {
            self.reset_ex_completion();
            return;
        }
        let len = suggestions.len();
        let next_idx = match self.ex_completion_index {
            None => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
            Some(cur) => {
                if forward {
                    (cur + 1) % len
                } else {
                    (cur + len - 1) % len
                }
            }
        };
        self.ex_completion_index = Some(next_idx);
        self.command_input.text = suggestions[next_idx].completion.clone();
        self.command_input.cursor_byte = self.command_input.text.len();
    }

    fn execute_ex_command(
        &mut self,
        cmd: ExCommand,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        match cmd {
            ExCommand::NoHighlight => {
                self.search.clear_highlight();
                effects.push(VimEffect::ModeChanged(VimMode::Normal));
            }
            ExCommand::GotoLine(line_1based) => {
                let target_line = line_1based
                    .saturating_sub(1)
                    .min(buffer.len_lines().saturating_sub(1));
                let pos = first_non_blank_on_line(buffer, target_line);
                buffer.set_cursor(pos);
                self.desired_col = Some(byte_offset_to_char_col(buffer, pos));
                self.desired_x = None;
                effects.push(VimEffect::ModeChanged(VimMode::Normal));
            }
            ExCommand::Substitute(spec) => {
                let pat = if spec.pattern.is_empty() {
                    self.search.pattern.clone()
                } else {
                    spec.pattern.clone()
                };
                if pat.is_empty() {
                    effects.push(VimEffect::ModeChanged(VimMode::Normal));
                    effects.push(VimEffect::ShowStatus(StatusMessage::error(
                        "E35: No previous regular expression",
                    )));
                    return;
                }
                let (start_line, end_line) =
                    resolve_line_range(buffer, spec.range, buffer.cursor(), self.last_visual_lines);

                if spec.flags.confirm {
                    match ConfirmSubstituteState::start(
                        buffer,
                        start_line,
                        end_line,
                        &pat,
                        &spec.replacement,
                        spec.flags,
                    ) {
                        Ok(Some(state)) => {
                            if let Some(m) = state.current_match() {
                                buffer.set_cursor(m.start);
                            }
                            buffer.end_edit_group();
                            buffer.begin_edit_group();
                            self.confirm_sub = Some(state);
                            self.mode = VimMode::ConfirmSubstitute;
                            effects.push(VimEffect::ModeChanged(VimMode::ConfirmSubstitute));
                        }
                        Ok(None) => {
                            effects.push(VimEffect::ModeChanged(VimMode::Normal));
                            effects.push(VimEffect::ShowStatus(StatusMessage::error(format!(
                                "Pattern not found: {pat}"
                            ))));
                        }
                        Err(e) => {
                            effects.push(VimEffect::ModeChanged(VimMode::Normal));
                            effects.push(VimEffect::ShowStatus(StatusMessage::error(e)));
                        }
                    }
                } else {
                    match execute_substitute_immediate(
                        buffer,
                        start_line,
                        end_line,
                        &pat,
                        &spec.replacement,
                        spec.flags,
                    ) {
                        Ok(report) if report.replacements == 0 => {
                            effects.push(VimEffect::ModeChanged(VimMode::Normal));
                            effects.push(VimEffect::ShowStatus(StatusMessage::error(format!(
                                "Pattern not found: {pat}"
                            ))));
                        }
                        Ok(report) => {
                            effects.push(VimEffect::BufferChanged);
                            effects.push(VimEffect::ModeChanged(VimMode::Normal));
                            effects.push(VimEffect::ShowStatus(StatusMessage::info(format!(
                                "{} substitution{} on {} line{}",
                                report.replacements,
                                if report.replacements == 1 { "" } else { "s" },
                                report.lines_changed,
                                if report.lines_changed == 1 { "" } else { "s" },
                            ))));
                        }
                        Err(e) => {
                            effects.push(VimEffect::ModeChanged(VimMode::Normal));
                            effects.push(VimEffect::ShowStatus(StatusMessage::error(e)));
                        }
                    }
                }
            }
            other => {
                effects.push(VimEffect::ModeChanged(VimMode::Normal));
                effects.push(VimEffect::ExecuteEx(other));
            }
        }
    }

    // -------------------------------------------------------------------------
    // Interactive `:s/.../.../c` Confirmation Mode
    // -------------------------------------------------------------------------

    fn handle_confirm_substitute(
        &mut self,
        key: KeyInput,
        buffer: &mut TextBuffer,
    ) -> Vec<VimEffect> {
        let mut effects = Vec::new();
        let Some(mut state) = self.confirm_sub.take() else {
            self.mode = VimMode::Normal;
            return effects;
        };

        let mut finish = false;
        let mut mutated = false;

        match key.code {
            KeyCode::Escape => finish = true,
            KeyCode::Char(c) if key.modifiers.ctrl && (c == 'c' || c == '[') => finish = true,
            KeyCode::Char('y' | 'Y') => {
                state.apply_current(buffer);
                mutated = true;
            }
            KeyCode::Char('n' | 'N') => {
                state.skip_current();
            }
            KeyCode::Char('a' | 'A') => {
                state.apply_all_remaining(buffer);
                mutated = true;
                finish = true;
            }
            KeyCode::Char('l' | 'L') => {
                state.apply_current(buffer);
                mutated = true;
                finish = true;
            }
            KeyCode::Char('q' | 'Q') => {
                finish = true;
            }
            _ => {
                // Keep waiting for valid choice.
                self.confirm_sub = Some(state);
                return effects;
            }
        }

        if mutated {
            effects.push(VimEffect::BufferChanged);
        }

        if finish || state.is_done() {
            buffer.end_edit_group();
            let report = state.report();
            let cur = clamp_normal_cursor(buffer, buffer.cursor());
            buffer.set_cursor(cur);
            self.mode = VimMode::Normal;
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
            if report.replacements > 0 {
                effects.push(VimEffect::ShowStatus(StatusMessage::info(format!(
                    "{} substitution{} on {} line{}",
                    report.replacements,
                    if report.replacements == 1 { "" } else { "s" },
                    report.lines_changed,
                    if report.lines_changed == 1 { "" } else { "s" },
                ))));
            }
        } else {
            if let Some(next_match) = state.current_match() {
                buffer.set_cursor(next_match.start);
            }
            self.confirm_sub = Some(state);
        }

        effects
    }

    // -------------------------------------------------------------------------
    // Incremental Search (`/` and `?`)
    // -------------------------------------------------------------------------

    fn handle_search_input(
        &mut self,
        dir: SearchDirection,
        key: KeyInput,
        buffer: &mut TextBuffer,
    ) -> Vec<VimEffect> {
        let mut effects = Vec::new();
        if key.code == KeyCode::Escape
            || (key.modifiers.ctrl && matches!(key.code, KeyCode::Char('[') | KeyCode::Char('c')))
        {
            // Cancel incremental search and restore original cursor.
            buffer.set_cursor(clamp_normal_cursor(buffer, self.search_origin_cursor));
            self.search_match_counter = None;
            self.mode = VimMode::Normal;
            effects.push(VimEffect::ModeChanged(VimMode::Normal));
            return effects;
        }

        let mut query_changed = false;
        match key.code {
            KeyCode::Enter => {
                let pat = self.command_input.text.clone();
                self.mode = VimMode::Normal;
                self.search_match_counter = None;
                effects.push(VimEffect::ModeChanged(VimMode::Normal));
                let active_pat = if pat.is_empty() {
                    self.search.pattern.clone()
                } else {
                    self.search.pattern = pat.clone();
                    self.search.push_history(&pat);
                    pat
                };
                self.search.direction = dir;
                if active_pat.is_empty() {
                    return effects;
                }
                self.search.highlight_active = true;
                if let Some(jump) =
                    self.search
                        .jump(buffer, &active_pat, self.search_origin_cursor, dir, false)
                {
                    buffer.set_cursor(jump.range.start);
                    self.desired_col = Some(byte_offset_to_char_col(buffer, jump.range.start));
                    self.desired_x = None;
                    let prefix = if jump.wrapped { "Search wrapped " } else { "" };
                    effects.push(VimEffect::ShowStatus(StatusMessage::info(format!(
                        "{prefix}[{}/{}]",
                        jump.match_index + 1,
                        jump.total_matches
                    ))));
                } else {
                    buffer.set_cursor(clamp_normal_cursor(buffer, self.search_origin_cursor));
                    effects.push(VimEffect::ShowStatus(StatusMessage::error(format!(
                        "Pattern not found: {active_pat}"
                    ))));
                }
                return effects;
            }
            KeyCode::Backspace => {
                if !self.command_input.backspace() {
                    buffer.set_cursor(clamp_normal_cursor(buffer, self.search_origin_cursor));
                    self.search_match_counter = None;
                    self.mode = VimMode::Normal;
                    effects.push(VimEffect::ModeChanged(VimMode::Normal));
                    return effects;
                }
                query_changed = true;
            }
            KeyCode::Delete => {
                self.command_input.delete_forward();
                query_changed = true;
            }
            KeyCode::Left => self.command_input.move_left(),
            KeyCode::Right => self.command_input.move_right(),
            KeyCode::Home => self.command_input.cursor_byte = 0,
            KeyCode::End => self.command_input.cursor_byte = self.command_input.text.len(),
            KeyCode::Up => {
                self.command_input.history_prev(&self.search.history);
                query_changed = true;
            }
            KeyCode::Down => {
                self.command_input.history_next(&self.search.history);
                query_changed = true;
            }
            KeyCode::Char(ch) if !key.modifiers.ctrl => {
                let mut buf = [0u8; 4];
                self.command_input.insert_str(ch.encode_utf8(&mut buf));
                query_changed = true;
            }
            _ => {}
        }

        // Live incremental search preview.
        if query_changed {
            let pat = self.command_input.text.clone();
            if pat.is_empty() {
                buffer.set_cursor(clamp_normal_cursor(buffer, self.search_origin_cursor));
                self.search_match_counter = None;
            } else if let Some(jump) =
                self.search
                    .jump(buffer, &pat, self.search_origin_cursor, dir, false)
            {
                buffer.set_cursor(jump.range.start);
                self.search_match_counter = Some((jump.match_index + 1, jump.total_matches));
            } else {
                buffer.set_cursor(clamp_normal_cursor(buffer, self.search_origin_cursor));
                self.search_match_counter = Some((0, 0));
            }
        }

        effects
    }

    fn repeat_search(
        &mut self,
        reverse: bool,
        count: usize,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        if self.search.pattern.is_empty() {
            effects.push(VimEffect::ShowStatus(StatusMessage::error(
                "E35: No previous regular expression",
            )));
            return;
        }
        let dir = if reverse {
            match self.search.direction {
                SearchDirection::Forward => SearchDirection::Backward,
                SearchDirection::Backward => SearchDirection::Forward,
            }
        } else {
            self.search.direction
        };

        self.search.highlight_active = true;
        let pat = self.search.pattern.clone();
        let mut last_jump = None;
        for _ in 0..count.max(1) {
            if let Some(jump) = self.search.jump(buffer, &pat, buffer.cursor(), dir, true) {
                buffer.set_cursor(jump.range.start);
                last_jump = Some(jump);
            } else {
                break;
            }
        }

        if let Some(jump) = last_jump {
            self.desired_col = Some(byte_offset_to_char_col(buffer, jump.range.start));
            self.desired_x = None;
            let prefix = if jump.wrapped { "Search wrapped " } else { "" };
            effects.push(VimEffect::ShowStatus(StatusMessage::info(format!(
                "{prefix}[{}/{}]",
                jump.match_index + 1,
                jump.total_matches
            ))));
        } else {
            effects.push(VimEffect::ShowStatus(StatusMessage::error(format!(
                "Pattern not found: {pat}"
            ))));
        }
    }

    fn search_word_under_cursor(
        &mut self,
        dir: SearchDirection,
        count: usize,
        buffer: &mut TextBuffer,
        effects: &mut Vec<VimEffect>,
    ) {
        let Some(pat) = word_under_cursor_pattern(buffer, buffer.cursor()) else {
            effects.push(VimEffect::ShowStatus(StatusMessage::error(
                "E348: No string under cursor",
            )));
            return;
        };
        self.search.pattern = pat.clone();
        self.search.direction = dir;
        self.search.highlight_active = true;
        self.search.push_history(&pat);
        self.repeat_search(false, count, buffer, effects);
    }

    // -------------------------------------------------------------------------
    // Dot-Repeat (`.`)
    // -------------------------------------------------------------------------

    fn repeat_last_change(
        &mut self,
        override_count: Option<usize>,
        buffer: &mut TextBuffer,
        layout: &mut dyn MotionLayout,
        system_clipboard: Option<&str>,
        effects: &mut Vec<VimEffect>,
    ) {
        let Some(change) = self.last_change.clone() else {
            return;
        };

        match change {
            RepeatableChange::OperatorMotion {
                op,
                motion,
                count,
                reg,
            } => {
                let c = override_count.unwrap_or(count);
                let start = clamp_normal_cursor(buffer, buffer.cursor());
                let outcome = resolve_motion(
                    buffer,
                    start,
                    motion,
                    c,
                    true,
                    false,
                    self.desired_col,
                    self.desired_x,
                    layout,
                );
                if !outcome.failed {
                    let (range, linewise) = motion_byte_range(buffer, start, outcome);
                    let res = apply_operator(
                        buffer,
                        &mut self.registers,
                        op,
                        range,
                        linewise,
                        reg,
                        self.config.indent_width,
                        self.config.reflow_width,
                    );
                    if let Some(clip) = res.clipboard_write {
                        effects.push(VimEffect::WriteClipboard(clip));
                    }
                    effects.push(VimEffect::BufferChanged);
                }
            }
            RepeatableChange::OperatorLine { op, count, reg } => {
                let c = override_count.unwrap_or(count);
                let saved = self.last_change.clone();
                self.apply_operator_lines(op, c, reg, buffer, effects);
                self.last_change = saved;
            }
            RepeatableChange::OperatorTextObject {
                op,
                obj,
                count,
                reg,
            } => {
                let c = override_count.unwrap_or(count);
                let saved = self.last_change.clone();
                self.apply_operator_text_object(op, obj, c, reg, buffer, effects);
                self.last_change = saved;
            }
            RepeatableChange::DeleteChar {
                forward,
                count,
                reg,
            } => {
                let c = override_count.unwrap_or(count);
                self.delete_chars(forward, c, reg, buffer, effects);
            }
            RepeatableChange::DeleteToEol { count, reg } => {
                let c = override_count.unwrap_or(count);
                self.delete_to_eol(c, reg, buffer, effects);
            }
            RepeatableChange::ToggleCaseChar { count } => {
                let c = override_count.unwrap_or(count);
                self.toggle_case_chars(c, buffer, effects);
            }
            RepeatableChange::ToggleChecklist { count } => {
                let c = override_count.unwrap_or(count);
                if self.toggle_checklist_lines(c, buffer) {
                    effects.push(VimEffect::BufferChanged);
                }
            }
            RepeatableChange::JoinLines {
                count,
                preserve_spaces,
            } => {
                let c = override_count.unwrap_or(count);
                join_lines(buffer, c, preserve_spaces);
                effects.push(VimEffect::BufferChanged);
            }
            RepeatableChange::ReplaceChar { ch, count } => {
                let c = override_count.unwrap_or(count);
                if replace_chars_inline(buffer, ch, c).is_some() {
                    effects.push(VimEffect::BufferChanged);
                }
            }
            RepeatableChange::Put { after, count, reg } => {
                let c = override_count.unwrap_or(count);
                let content = self.registers.read(reg, system_clipboard);
                if !content.is_empty() {
                    put_register(buffer, &content, after, c);
                    effects.push(VimEffect::BufferChanged);
                }
            }
            RepeatableChange::InsertSession {
                entry,
                count,
                events,
            } => {
                let c = override_count.unwrap_or(count);
                let saved = self.last_change.clone();
                let mut temp_effects = Vec::new();
                self.begin_insert(entry, c, buffer, &mut temp_effects);
                replay_insert_events(buffer, &events);
                if let Some(ActiveInsertRecord::Plain {
                    events: ref mut rec_events,
                    ..
                }) = self.active_insert
                {
                    *rec_events = events;
                }
                self.finish_insert_session(buffer, effects);
                self.mode = VimMode::Normal;
                self.last_change = saved;
                effects.push(VimEffect::BufferChanged);
            }
            RepeatableChange::ChangeMotion {
                motion,
                count,
                reg,
                events,
            } => {
                let c = override_count.unwrap_or(count);
                let start = clamp_normal_cursor(buffer, buffer.cursor());
                let outcome = resolve_motion(
                    buffer,
                    start,
                    motion,
                    c,
                    true,
                    true,
                    self.desired_col,
                    self.desired_x,
                    layout,
                );
                if !outcome.failed {
                    let (range, linewise) = motion_byte_range(buffer, start, outcome);
                    let res = apply_operator(
                        buffer,
                        &mut self.registers,
                        Operator::Change,
                        range,
                        linewise,
                        reg,
                        self.config.indent_width,
                        self.config.reflow_width,
                    );
                    if let Some(clip) = res.clipboard_write {
                        effects.push(VimEffect::WriteClipboard(clip));
                    }
                    replay_insert_events(buffer, &events);
                    buffer.end_edit_group();
                    let cur = buffer.cursor();
                    let line = buffer.byte_to_line(cur);
                    let content = buffer.line_content_byte_range(line);
                    let pos = if cur > content.start {
                        buffer.prev_char_boundary(cur)
                    } else {
                        content.start
                    };
                    buffer.set_cursor(clamp_normal_cursor(buffer, pos));
                    effects.push(VimEffect::BufferChanged);
                }
            }
            RepeatableChange::ChangeLine { count, reg, events } => {
                let c = override_count.unwrap_or(count);
                let cur_line = buffer.byte_to_line(buffer.cursor());
                let last_line = (cur_line + c.max(1) - 1).min(buffer.len_lines().saturating_sub(1));
                let start = buffer.line_byte_range(cur_line).start;
                let end = buffer.line_byte_range(last_line).end;
                let res = apply_operator(
                    buffer,
                    &mut self.registers,
                    Operator::Change,
                    start..end,
                    true,
                    reg,
                    self.config.indent_width,
                    self.config.reflow_width,
                );
                if let Some(clip) = res.clipboard_write {
                    effects.push(VimEffect::WriteClipboard(clip));
                }
                replay_insert_events(buffer, &events);
                buffer.end_edit_group();
                let cur = buffer.cursor();
                let line = buffer.byte_to_line(cur);
                let content = buffer.line_content_byte_range(line);
                let pos = if cur > content.start {
                    buffer.prev_char_boundary(cur)
                } else {
                    content.start
                };
                buffer.set_cursor(clamp_normal_cursor(buffer, pos));
                effects.push(VimEffect::BufferChanged);
            }
            RepeatableChange::ChangeTextObject {
                obj,
                count,
                reg,
                events,
            } => {
                let c = override_count.unwrap_or(count);
                if let Some(resolved) = resolve_text_object(buffer, buffer.cursor(), obj, c) {
                    let res = apply_operator(
                        buffer,
                        &mut self.registers,
                        Operator::Change,
                        resolved.range,
                        resolved.linewise,
                        reg,
                        self.config.indent_width,
                        self.config.reflow_width,
                    );
                    if let Some(clip) = res.clipboard_write {
                        effects.push(VimEffect::WriteClipboard(clip));
                    }
                    replay_insert_events(buffer, &events);
                    buffer.end_edit_group();
                    let cur = buffer.cursor();
                    let line = buffer.byte_to_line(cur);
                    let content = buffer.line_content_byte_range(line);
                    let pos = if cur > content.start {
                        buffer.prev_char_boundary(cur)
                    } else {
                        content.start
                    };
                    buffer.set_cursor(clamp_normal_cursor(buffer, pos));
                    effects.push(VimEffect::BufferChanged);
                }
            }
            RepeatableChange::SubstituteChar { count, reg, events } => {
                let c = override_count.unwrap_or(count);
                let cur = clamp_normal_cursor(buffer, buffer.cursor());
                let line = buffer.byte_to_line(cur);
                let content = buffer.line_content_byte_range(line);
                let mut end = cur;
                for _ in 0..c.max(1) {
                    if end >= content.end {
                        break;
                    }
                    end = buffer.next_char_boundary(end);
                }
                apply_operator(
                    buffer,
                    &mut self.registers,
                    Operator::Change,
                    cur..end,
                    false,
                    reg,
                    self.config.indent_width,
                    self.config.reflow_width,
                );
                replay_insert_events(buffer, &events);
                buffer.end_edit_group();
                let pos = clamp_normal_cursor(buffer, buffer.prev_char_boundary(buffer.cursor()));
                buffer.set_cursor(pos);
                effects.push(VimEffect::BufferChanged);
            }
            RepeatableChange::ChangeToEol { count, reg, events } => {
                let c = override_count.unwrap_or(count);
                let cur = clamp_normal_cursor(buffer, buffer.cursor());
                let cur_line = buffer.byte_to_line(cur);
                let target_line =
                    (cur_line + c.max(1) - 1).min(buffer.len_lines().saturating_sub(1));
                let end = buffer.line_content_byte_range(target_line).end;
                apply_operator(
                    buffer,
                    &mut self.registers,
                    Operator::Change,
                    cur..end,
                    false,
                    reg,
                    self.config.indent_width,
                    self.config.reflow_width,
                );
                replay_insert_events(buffer, &events);
                buffer.end_edit_group();
                let pos = clamp_normal_cursor(buffer, buffer.prev_char_boundary(buffer.cursor()));
                buffer.set_cursor(pos);
                effects.push(VimEffect::BufferChanged);
            }
            RepeatableChange::ReplaceModeSession { typed } => {
                buffer.end_edit_group();
                buffer.begin_edit_group();
                for ch in typed.chars() {
                    let cur = buffer.cursor();
                    if ch == '\n' {
                        buffer.replace_range(cur..cur, "\n");
                    } else {
                        let line = buffer.byte_to_line(cur);
                        let content = buffer.line_content_byte_range(line);
                        let mut b = [0u8; 4];
                        let s = ch.encode_utf8(&mut b);
                        if cur < content.end {
                            let next = buffer.next_char_boundary(cur);
                            buffer.replace_range(cur..next, s);
                        } else {
                            buffer.replace_range(cur..cur, s);
                        }
                    }
                }
                buffer.end_edit_group();
                let pos = clamp_normal_cursor(buffer, buffer.prev_char_boundary(buffer.cursor()));
                buffer.set_cursor(pos);
                effects.push(VimEffect::BufferChanged);
            }
            RepeatableChange::VisualBlockInsert {
                height,
                append,
                inserted,
            } => {
                let start_line = buffer.byte_to_line(buffer.cursor());
                let col = byte_offset_to_char_col(buffer, buffer.cursor());
                let end_line = (start_line + height.saturating_sub(1))
                    .min(buffer.len_lines().saturating_sub(1));
                let rect = VisualBlockRect {
                    start_line,
                    end_line,
                    start_col: col,
                    end_col: col,
                };
                buffer.end_edit_group();
                buffer.begin_edit_group();
                let pos = line_char_col_to_byte(
                    buffer,
                    start_line,
                    if append { col + 1 } else { col },
                    false,
                );
                buffer.replace_range(pos..pos, &inserted);
                replicate_visual_block_insert(buffer, rect, &inserted, append);
                buffer.end_edit_group();
                buffer.set_cursor(line_char_col_to_byte(buffer, start_line, col, true));
                effects.push(VimEffect::BufferChanged);
            }
        }
    }
}

fn replay_insert_events(buffer: &mut TextBuffer, events: &[InsertEvent]) {
    for ev in events {
        match ev {
            InsertEvent::Text(s) => buffer.insert_at_selection(s),
            InsertEvent::Backspace => buffer.backspace(),
            InsertEvent::Delete => buffer.delete_forward(),
        }
    }
}

/// Apply a macOS-style `Selection` conversion helper (unused outside tests/host).
#[allow(dead_code)]
pub fn selection_from_range(range: Range<usize>) -> Selection {
    Selection::new(range.start, range.end)
}

#[cfg(test)]
mod tests;
