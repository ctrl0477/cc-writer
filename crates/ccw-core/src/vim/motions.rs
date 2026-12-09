//! Pure Vim motion resolution over [`TextBuffer`].
//!
//! All offsets are UTF-8 byte offsets aligned on valid char boundaries.
//! Soft-wrap visual line motions (`j`/`k` by default, `gj`/`gk` swapped) and
//! viewport motions (`H`/`M`/`L`) delegate cleanly through [`MotionLayout`] so
//! `ccw-core` remains 100% free of GPUI/pixel dependencies.

use crate::buffer::TextBuffer;
use std::ops::Range;

/// Layout delegate implemented by the GPUI editor canvas (and mockable in tests)
/// to provide soft-wrapped visual line movement and visible viewport line ranges.
pub trait MotionLayout {
    /// Move vertically by `delta_visual_lines` (negative = up, positive = down),
    /// returning `(new_byte_offset, preserved_desired_x)`.
    fn move_visual_lines(
        &mut self,
        buffer: &TextBuffer,
        byte_offset: usize,
        delta_visual_lines: isize,
        desired_x: Option<f32>,
    ) -> (usize, f32);

    /// Return `(top_visible_line, bottom_visible_line)` inclusive 0-based logical line indices.
    fn viewport_line_range(&self, buffer: &TextBuffer) -> (usize, usize);

    /// Return the approximate number of visible rows in the viewport (for Ctrl+D/U/F/B).
    fn viewport_rows(&self) -> usize {
        24
    }
}

/// Default headless layout fallback that treats every logical line as a single visual row.
#[derive(Debug, Default, Clone, Copy)]
pub struct LogicalMotionLayout {
    pub top_line: usize,
    pub bottom_line: Option<usize>,
    pub rows: usize,
}

impl LogicalMotionLayout {
    pub fn new() -> Self {
        Self {
            top_line: 0,
            bottom_line: None,
            rows: 24,
        }
    }

    pub fn with_viewport(top_line: usize, bottom_line: usize) -> Self {
        Self {
            top_line,
            bottom_line: Some(bottom_line),
            rows: bottom_line.saturating_sub(top_line) + 1,
        }
    }
}

impl MotionLayout for LogicalMotionLayout {
    fn move_visual_lines(
        &mut self,
        buffer: &TextBuffer,
        byte_offset: usize,
        delta_visual_lines: isize,
        desired_x: Option<f32>,
    ) -> (usize, f32) {
        let cur_line = buffer.byte_to_line(byte_offset);
        let cur_col = byte_offset_to_char_col(buffer, byte_offset);
        let target_col = desired_x.map(|x| x.max(0.0) as usize).unwrap_or(cur_col);
        let last_line = buffer.len_lines().saturating_sub(1);
        let target_line =
            (cur_line as isize + delta_visual_lines).clamp(0, last_line as isize) as usize;
        let offset = line_char_col_to_byte(buffer, target_line, target_col, true);
        (offset, target_col as f32)
    }

    fn viewport_line_range(&self, buffer: &TextBuffer) -> (usize, usize) {
        let last = buffer.len_lines().saturating_sub(1);
        let top = self.top_line.min(last);
        let bottom = self.bottom_line.unwrap_or(last).min(last).max(top);
        (top, bottom)
    }

    fn viewport_rows(&self) -> usize {
        if self.rows == 0 { 24 } else { self.rows }
    }
}

/// Kind of find/till character motion (`f`, `F`, `t`, `T`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharSearchKind {
    FindForward,
    FindBackward,
    TillForward,
    TillBackward,
}

impl CharSearchKind {
    pub fn reversed(self) -> Self {
        match self {
            Self::FindForward => Self::FindBackward,
            Self::FindBackward => Self::FindForward,
            Self::TillForward => Self::TillBackward,
            Self::TillBackward => Self::TillForward,
        }
    }

    pub fn is_forward(self) -> bool {
        matches!(self, Self::FindForward | Self::TillForward)
    }

    pub fn is_till(self) -> bool {
        matches!(self, Self::TillForward | Self::TillBackward)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastCharSearch {
    pub kind: CharSearchKind,
    pub ch: char,
}

/// Concrete Vim motion specification (repeatable & testable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    /// `j` / `k`: respects `visual_line_motions` in Normal/Visual-Char, logical in Line/Operator.
    Down {
        visual: bool,
    },
    Up {
        visual: bool,
    },
    WordForward,
    WordBackward,
    WordEnd,
    WordEndBackward,
    BigWordForward,
    BigWordBackward,
    BigWordEnd,
    BigWordEndBackward,
    LineStart,
    FirstNonBlank,
    LineEnd,
    LastNonBlank,
    DocStart {
        explicit_line: bool,
    },
    DocEnd {
        explicit_line: bool,
    },
    MatchingPair,
    ParagraphBackward,
    ParagraphForward,
    SentenceBackward,
    SentenceForward,
    CharSearch {
        kind: CharSearchKind,
        ch: char,
        is_repeat: bool,
    },
    ViewportTop,
    ViewportMiddle,
    ViewportBottom,
}

/// Result of resolving a [`Motion`] from a starting byte offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionOutcome {
    /// New cursor byte offset after the motion.
    pub target: usize,
    /// Whether this motion is linewise for operators (e.g., `j`, `k`, `gg`, `G`, `H`, `M`, `L`).
    pub linewise: bool,
    /// Whether the character at `max(start, target)` is included when used with an operator.
    pub inclusive: bool,
    /// Explicit desired char column update (`Some(usize::MAX)` means stick to EOL after `$`).
    pub desired_col: Option<usize>,
    /// Explicit desired visual X update from `MotionLayout`.
    pub desired_x: Option<f32>,
    /// Whether this motion failed to find a target (e.g., `f` char not found) and should abort an operator.
    pub failed: bool,
}

/// Clamp `byte_offset` so it sits on a valid Normal-mode cursor position on its line
/// (on the last char of a non-empty line rather than on `\n` or EOF past content).
pub fn clamp_normal_cursor(buffer: &TextBuffer, byte_offset: usize) -> usize {
    if buffer.is_empty() {
        return 0;
    }
    let clamped = buffer.clamp_to_char_boundary(byte_offset);
    let line = buffer.byte_to_line(clamped);
    let content = buffer.line_content_byte_range(line);
    if content.is_empty() {
        content.start
    } else if clamped >= content.end {
        buffer.prev_char_boundary(content.end)
    } else {
        clamped
    }
}

/// Convert a byte offset to its 0-based char column within its logical line.
pub fn byte_offset_to_char_col(buffer: &TextBuffer, byte_offset: usize) -> usize {
    let clamped = buffer.clamp_to_char_boundary(byte_offset);
    let line = buffer.byte_to_line(clamped);
    let line_start_char = buffer.rope().line_to_char(line);
    let cur_char = buffer.rope().byte_to_char(clamped);
    cur_char.saturating_sub(line_start_char)
}

/// Convert `(line_idx, char_col)` to a UTF-8 byte offset within `line_idx`.
/// If `clamp_to_last_char` is true (Normal mode), clamps to the last character of non-empty lines.
pub fn line_char_col_to_byte(
    buffer: &TextBuffer,
    line_idx: usize,
    char_col: usize,
    clamp_to_last_char: bool,
) -> usize {
    let line_idx = line_idx.min(buffer.len_lines().saturating_sub(1));
    let content = buffer.line_content_byte_range(line_idx);
    if content.is_empty() {
        return content.start;
    }
    let start_char = buffer.rope().byte_to_char(content.start);
    let end_char = buffer.rope().byte_to_char(content.end);
    let len_chars = end_char - start_char;
    let max_col = if clamp_to_last_char {
        len_chars.saturating_sub(1)
    } else {
        len_chars
    };
    let target_char = start_char + char_col.min(max_col);
    buffer.rope().char_to_byte(target_char)
}

/// First non-whitespace byte offset on `line_idx` (or `content.start` if blank/empty).
pub fn first_non_blank_on_line(buffer: &TextBuffer, line_idx: usize) -> usize {
    let line_idx = line_idx.min(buffer.len_lines().saturating_sub(1));
    let content = buffer.line_content_byte_range(line_idx);
    let text = buffer.line_text(line_idx);
    for (idx, ch) in text.char_indices() {
        if !ch.is_whitespace() {
            return content.start + idx;
        }
    }
    if content.is_empty() {
        content.start
    } else {
        buffer.prev_char_boundary(content.end)
    }
}

/// Last non-whitespace byte offset on `line_idx` (or `content.start` if blank/empty).
pub fn last_non_blank_on_line(buffer: &TextBuffer, line_idx: usize) -> usize {
    let line_idx = line_idx.min(buffer.len_lines().saturating_sub(1));
    let content = buffer.line_content_byte_range(line_idx);
    let text = buffer.line_text(line_idx);
    for (idx, ch) in text.char_indices().rev() {
        if !ch.is_whitespace() {
            return content.start + idx;
        }
    }
    content.start
}

/// Compute the byte range covered by a [`MotionOutcome`] from `start` for an operator.
/// Returns `(byte_range, linewise)`.
pub fn motion_byte_range(
    buffer: &TextBuffer,
    start: usize,
    outcome: MotionOutcome,
) -> (Range<usize>, bool) {
    if outcome.linewise {
        let l1 = buffer.byte_to_line(start);
        let l2 = buffer.byte_to_line(outcome.target);
        let (first_line, last_line) = if l1 <= l2 { (l1, l2) } else { (l2, l1) };
        let range_start = buffer.line_byte_range(first_line).start;
        let range_end = buffer.line_byte_range(last_line).end;
        return (range_start..range_end, true);
    }

    let (lo, hi) = if start <= outcome.target {
        (start, outcome.target)
    } else {
        (outcome.target, start)
    };

    let end = if outcome.inclusive {
        // Include the character at `hi` if it is on a real character (not past line content end).
        let line = buffer.byte_to_line(hi);
        let content = buffer.line_content_byte_range(line);
        if hi < content.end {
            buffer.next_char_boundary(hi)
        } else {
            hi
        }
    } else {
        hi
    };

    (lo..end.max(lo), false)
}

/// Resolve `motion` repeated `count` times from `start`.
///
/// - `for_change`: `true` when invoked as the motion of `c` (enables Vim's `cw` -> `ce` rule).
/// - `for_operator`: `true` when invoked in operator-pending mode.
#[allow(clippy::too_many_arguments)]
pub fn resolve_motion(
    buffer: &TextBuffer,
    start: usize,
    motion: Motion,
    count: usize,
    for_operator: bool,
    for_change: bool,
    desired_col: Option<usize>,
    desired_x: Option<f32>,
    layout: &mut dyn MotionLayout,
) -> MotionOutcome {
    let count = count.max(1);
    let start = buffer.clamp_to_char_boundary(start);

    match motion {
        Motion::Left => {
            let line = buffer.byte_to_line(start);
            let content = buffer.line_content_byte_range(line);
            let mut pos = start;
            for _ in 0..count {
                if pos <= content.start {
                    break;
                }
                pos = buffer.prev_char_boundary(pos);
            }
            MotionOutcome {
                target: pos,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, pos)),
                desired_x: None,
                failed: for_operator && pos == start,
            }
        }
        Motion::Right => {
            let line = buffer.byte_to_line(start);
            let content = buffer.line_content_byte_range(line);
            let mut pos = start;
            if for_operator {
                // `dl` / `2dl` moves right up to `content.end` (exclusive).
                for _ in 0..count {
                    if pos >= content.end {
                        break;
                    }
                    pos = buffer.next_char_boundary(pos);
                }
                MotionOutcome {
                    target: pos,
                    linewise: false,
                    inclusive: false,
                    desired_col: Some(byte_offset_to_char_col(buffer, pos)),
                    desired_x: None,
                    failed: pos == start,
                }
            } else {
                let last_char = if content.is_empty() {
                    content.start
                } else {
                    buffer.prev_char_boundary(content.end)
                };
                for _ in 0..count {
                    if pos >= last_char {
                        break;
                    }
                    pos = buffer.next_char_boundary(pos);
                }
                MotionOutcome {
                    target: pos,
                    linewise: false,
                    inclusive: false,
                    desired_col: Some(byte_offset_to_char_col(buffer, pos)),
                    desired_x: None,
                    failed: false,
                }
            }
        }
        Motion::Down { visual } => {
            if visual && !for_operator {
                let (target, new_x) =
                    layout.move_visual_lines(buffer, start, count as isize, desired_x);
                let target = clamp_normal_cursor(buffer, target);
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive: false,
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: Some(new_x),
                    failed: false,
                }
            } else {
                let cur_line = buffer.byte_to_line(start);
                let last_line = buffer.len_lines().saturating_sub(1);
                let col = desired_col.unwrap_or_else(|| byte_offset_to_char_col(buffer, start));
                let target_line = (cur_line + count).min(last_line);
                let target = line_char_col_to_byte(buffer, target_line, col, true);
                MotionOutcome {
                    target,
                    linewise: true,
                    inclusive: false,
                    desired_col: Some(col),
                    desired_x: None,
                    failed: false,
                }
            }
        }
        Motion::Up { visual } => {
            if visual && !for_operator {
                let (target, new_x) =
                    layout.move_visual_lines(buffer, start, -(count as isize), desired_x);
                let target = clamp_normal_cursor(buffer, target);
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive: false,
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: Some(new_x),
                    failed: false,
                }
            } else {
                let cur_line = buffer.byte_to_line(start);
                let col = desired_col.unwrap_or_else(|| byte_offset_to_char_col(buffer, start));
                let target_line = cur_line.saturating_sub(count);
                let target = line_char_col_to_byte(buffer, target_line, col, true);
                MotionOutcome {
                    target,
                    linewise: true,
                    inclusive: false,
                    desired_col: Some(col),
                    desired_x: None,
                    failed: false,
                }
            }
        }
        Motion::WordForward => {
            if for_change {
                let (target, inclusive) = move_change_word(buffer, start, count, false);
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive,
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: None,
                    failed: false,
                }
            } else {
                let target = move_word_forward(buffer, start, count, false, for_operator);
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive: false,
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: None,
                    failed: false,
                }
            }
        }
        Motion::BigWordForward => {
            if for_change {
                let (target, inclusive) = move_change_word(buffer, start, count, true);
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive,
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: None,
                    failed: false,
                }
            } else {
                let target = move_word_forward(buffer, start, count, true, for_operator);
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive: false,
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: None,
                    failed: false,
                }
            }
        }
        Motion::WordBackward => {
            let target = move_word_backward(buffer, start, count, false);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::BigWordBackward => {
            let target = move_word_backward(buffer, start, count, true);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::WordEnd => {
            let target = move_word_end(buffer, start, count, false);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: true,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::BigWordEnd => {
            let target = move_word_end(buffer, start, count, true);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: true,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::WordEndBackward => {
            let target = move_word_end_backward(buffer, start, count, false);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: true,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::BigWordEndBackward => {
            let target = move_word_end_backward(buffer, start, count, true);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: true,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::LineStart => {
            let line = buffer.byte_to_line(start);
            let target = buffer.line_content_byte_range(line).start;
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(0),
                desired_x: None,
                failed: false,
            }
        }
        Motion::FirstNonBlank => {
            let line = buffer.byte_to_line(start);
            let target = first_non_blank_on_line(buffer, line);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::LineEnd => {
            let cur_line = buffer.byte_to_line(start);
            let last_line = buffer.len_lines().saturating_sub(1);
            // In Vim, `2$` moves to end of next line.
            let target_line = (cur_line + count - 1).min(last_line);
            let content = buffer.line_content_byte_range(target_line);
            let target = if content.is_empty() {
                content.start
            } else {
                buffer.prev_char_boundary(content.end)
            };
            MotionOutcome {
                target,
                linewise: false,
                inclusive: true,
                desired_col: Some(usize::MAX),
                desired_x: None,
                failed: false,
            }
        }
        Motion::LastNonBlank => {
            let cur_line = buffer.byte_to_line(start);
            let last_line = buffer.len_lines().saturating_sub(1);
            let target_line = (cur_line + count - 1).min(last_line);
            let target = last_non_blank_on_line(buffer, target_line);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: true,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::DocStart { explicit_line } => {
            let last_line = buffer.len_lines().saturating_sub(1);
            let line_idx = if explicit_line {
                count.saturating_sub(1).min(last_line)
            } else {
                0
            };
            let target = first_non_blank_on_line(buffer, line_idx);
            MotionOutcome {
                target,
                linewise: true,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::DocEnd { explicit_line } => {
            let last_line = buffer.len_lines().saturating_sub(1);
            let line_idx = if explicit_line {
                count.saturating_sub(1).min(last_line)
            } else {
                last_line
            };
            let target = first_non_blank_on_line(buffer, line_idx);
            MotionOutcome {
                target,
                linewise: true,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::MatchingPair => {
            if let Some(target) = find_matching_pair(buffer, start) {
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive: true,
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: None,
                    failed: false,
                }
            } else {
                MotionOutcome {
                    target: start,
                    linewise: false,
                    inclusive: true,
                    desired_col: None,
                    desired_x: None,
                    failed: true,
                }
            }
        }
        Motion::ParagraphBackward => {
            let target = move_paragraph_backward(buffer, start, count);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::ParagraphForward => {
            let target = move_paragraph_forward(buffer, start, count);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::SentenceBackward => {
            let target = move_sentence_backward(buffer, start, count);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::SentenceForward => {
            let target = move_sentence_forward(buffer, start, count);
            MotionOutcome {
                target,
                linewise: false,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::CharSearch {
            kind,
            ch,
            is_repeat,
        } => {
            if let Some(target) = find_char_on_line(buffer, start, kind, ch, count, is_repeat) {
                MotionOutcome {
                    target,
                    linewise: false,
                    inclusive: kind.is_forward(),
                    desired_col: Some(byte_offset_to_char_col(buffer, target)),
                    desired_x: None,
                    failed: false,
                }
            } else {
                MotionOutcome {
                    target: start,
                    linewise: false,
                    inclusive: kind.is_forward(),
                    desired_col: None,
                    desired_x: None,
                    failed: true,
                }
            }
        }
        Motion::ViewportTop => {
            let (top, bottom) = layout.viewport_line_range(buffer);
            let target_line = (top + count - 1).min(bottom);
            let target = first_non_blank_on_line(buffer, target_line);
            MotionOutcome {
                target,
                linewise: true,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::ViewportMiddle => {
            let (top, bottom) = layout.viewport_line_range(buffer);
            let target_line = top + (bottom.saturating_sub(top)) / 2;
            let target = first_non_blank_on_line(buffer, target_line);
            MotionOutcome {
                target,
                linewise: true,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
        Motion::ViewportBottom => {
            let (top, bottom) = layout.viewport_line_range(buffer);
            let target_line = bottom.saturating_sub(count - 1).max(top);
            let target = first_non_blank_on_line(buffer, target_line);
            MotionOutcome {
                target,
                linewise: true,
                inclusive: false,
                desired_col: Some(byte_offset_to_char_col(buffer, target)),
                desired_x: None,
                failed: false,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Punctuation,
}

#[inline]
fn char_class(ch: char, big_word: bool) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if big_word || ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punctuation
    }
}

fn move_word_forward(
    buffer: &TextBuffer,
    start_byte: usize,
    count: usize,
    big_word: bool,
    for_operator: bool,
) -> usize {
    let rope = buffer.rope();
    let total = rope.len_chars();
    if total == 0 {
        return 0;
    }
    let mut idx = rope.byte_to_char(start_byte).min(total.saturating_sub(1));

    for step in 0..count {
        if idx >= total {
            break;
        }
        let start_line = rope.char_to_line(idx);
        let c0 = rope.char(idx);
        let cls = char_class(c0, big_word);

        if cls != CharClass::Whitespace {
            // Skip remaining characters of the current word class.
            while idx < total && char_class(rope.char(idx), big_word) == cls {
                idx += 1;
            }
        }

        // For operator-pending on the last step (`dw` at end of line), Vim does not
        // pull the next line's first word across a newline if we're already at end of line.
        let mut crossed_newlines = 0usize;
        while idx < total && rope.char(idx).is_whitespace() {
            if rope.char(idx) == '\n' {
                if for_operator && step + 1 == count && rope.char_to_line(idx) == start_line {
                    return rope.char_to_byte(idx);
                }
                crossed_newlines += 1;
                idx += 1;
                // Stop on an empty line.
                if crossed_newlines >= 1 && idx < total && rope.char(idx) == '\n' {
                    break;
                }
            } else {
                idx += 1;
            }
        }
    }

    if idx >= total {
        if for_operator {
            buffer.len_bytes()
        } else {
            clamp_normal_cursor(buffer, buffer.len_bytes())
        }
    } else {
        let byte = rope.char_to_byte(idx);
        if for_operator {
            byte
        } else {
            clamp_normal_cursor(buffer, byte)
        }
    }
}

/// Vim's `cw` / `cW` special case: if on non-whitespace, behaves like `ce` (inclusive);
/// if on whitespace, changes only the whitespace before the next word.
fn move_change_word(
    buffer: &TextBuffer,
    start_byte: usize,
    count: usize,
    big_word: bool,
) -> (usize, bool) {
    let rope = buffer.rope();
    let total = rope.len_chars();
    if total == 0 {
        return (0, false);
    }
    let idx = rope.byte_to_char(start_byte).min(total.saturating_sub(1));
    let ch = rope.char(idx);
    if !ch.is_whitespace() {
        let end_byte = move_word_end(buffer, start_byte, count, big_word);
        (end_byte, true)
    } else {
        // Skip whitespace on current line; if count > 1, advance count-1 words then to word end.
        let mut cur = idx;
        while cur < total && rope.char(cur).is_whitespace() && rope.char(cur) != '\n' {
            cur += 1;
        }
        if count == 1 || cur >= total || rope.char(cur) == '\n' {
            (rope.char_to_byte(cur), false)
        } else {
            let end_byte = move_word_end(buffer, rope.char_to_byte(cur), count - 1, big_word);
            (end_byte, true)
        }
    }
}

fn move_word_backward(
    buffer: &TextBuffer,
    start_byte: usize,
    count: usize,
    big_word: bool,
) -> usize {
    let rope = buffer.rope();
    let total = rope.len_chars();
    if total == 0 {
        return 0;
    }
    let mut idx = rope.byte_to_char(start_byte).min(total);

    for _ in 0..count {
        if idx == 0 {
            break;
        }
        idx -= 1;

        // Skip whitespace backward, stopping on an empty line.
        while idx > 0 && rope.char(idx).is_whitespace() {
            if rope.char(idx) == '\n' && rope.char(idx - 1) == '\n' {
                return rope.char_to_byte(idx);
            }
            idx -= 1;
        }

        if idx == 0 && rope.char(0).is_whitespace() {
            return 0;
        }

        let cls = char_class(rope.char(idx), big_word);
        while idx > 0 && char_class(rope.char(idx - 1), big_word) == cls {
            idx -= 1;
        }
    }

    rope.char_to_byte(idx)
}

fn move_word_end(buffer: &TextBuffer, start_byte: usize, count: usize, big_word: bool) -> usize {
    let rope = buffer.rope();
    let total = rope.len_chars();
    if total == 0 {
        return 0;
    }
    let mut idx = rope.byte_to_char(start_byte).min(total.saturating_sub(1));

    for _ in 0..count {
        if idx + 1 >= total {
            idx = total.saturating_sub(1);
            break;
        }
        idx += 1;

        // Skip whitespace forward.
        while idx < total && rope.char(idx).is_whitespace() {
            idx += 1;
        }
        if idx >= total {
            idx = total.saturating_sub(1);
            break;
        }

        let cls = char_class(rope.char(idx), big_word);
        while idx + 1 < total && char_class(rope.char(idx + 1), big_word) == cls {
            idx += 1;
        }
    }

    clamp_normal_cursor(buffer, rope.char_to_byte(idx))
}

fn move_word_end_backward(
    buffer: &TextBuffer,
    start_byte: usize,
    count: usize,
    big_word: bool,
) -> usize {
    let rope = buffer.rope();
    let total = rope.len_chars();
    if total == 0 {
        return 0;
    }
    let mut idx = rope.byte_to_char(start_byte).min(total.saturating_sub(1));

    for _ in 0..count {
        if idx == 0 {
            break;
        }
        let cls = char_class(rope.char(idx), big_word);
        if cls != CharClass::Whitespace {
            // Move to start of current word, then one step back.
            while idx > 0 && char_class(rope.char(idx - 1), big_word) == cls {
                idx -= 1;
            }
        }
        if idx == 0 {
            break;
        }
        idx -= 1;
        // Skip whitespace backward to land on the end of the previous word.
        while idx > 0 && rope.char(idx).is_whitespace() {
            idx -= 1;
        }
    }

    clamp_normal_cursor(buffer, rope.char_to_byte(idx))
}

fn find_matching_pair(buffer: &TextBuffer, start_byte: usize) -> Option<usize> {
    let rope = buffer.rope();
    let total = rope.len_chars();
    if total == 0 {
        return None;
    }

    let cur_line = buffer.byte_to_line(start_byte);
    let content = buffer.line_content_byte_range(cur_line);
    let mut char_idx = rope.byte_to_char(start_byte.min(content.end));
    let line_end_char = rope.byte_to_char(content.end);

    // Search from cursor to end of current line for a supported delimiter.
    let mut found_delim = None;
    while char_idx < line_end_char {
        let ch = rope.char(char_idx);
        if let Some((partner, is_open)) = pair_for_char(ch) {
            found_delim = Some((char_idx, ch, partner, is_open));
            break;
        }
        char_idx += 1;
    }

    let (delim_idx, open_or_close, partner, is_open) = found_delim?;
    let mut depth = 1usize;

    if is_open {
        let mut i = delim_idx + 1;
        while i < total {
            let ch = rope.char(i);
            if ch == open_or_close {
                depth += 1;
            } else if ch == partner {
                depth -= 1;
                if depth == 0 {
                    return Some(rope.char_to_byte(i));
                }
            }
            i += 1;
        }
    } else {
        let mut i = delim_idx;
        while i > 0 {
            i -= 1;
            let ch = rope.char(i);
            if ch == open_or_close {
                depth += 1;
            } else if ch == partner {
                depth -= 1;
                if depth == 0 {
                    return Some(rope.char_to_byte(i));
                }
            }
        }
    }

    None
}

fn pair_for_char(ch: char) -> Option<(char, bool)> {
    match ch {
        '(' => Some((')', true)),
        ')' => Some(('(', false)),
        '[' => Some((']', true)),
        ']' => Some(('[', false)),
        '{' => Some(('}', true)),
        '}' => Some(('{', false)),
        '<' => Some(('>', true)),
        '>' => Some(('<', false)),
        _ => None,
    }
}

fn is_blank_line(buffer: &TextBuffer, line_idx: usize) -> bool {
    buffer.line_text(line_idx).trim().is_empty()
}

fn move_paragraph_backward(buffer: &TextBuffer, start_byte: usize, count: usize) -> usize {
    let mut line = buffer.byte_to_line(start_byte);
    for _ in 0..count {
        if line == 0 {
            return 0;
        }
        // Skip blank lines immediately above.
        while line > 0 && is_blank_line(buffer, line - 1) {
            line -= 1;
        }
        // Skip non-blank lines.
        while line > 0 && !is_blank_line(buffer, line - 1) {
            line -= 1;
        }
        line = line.saturating_sub(1);
    }
    buffer.line_to_byte(line)
}

fn move_paragraph_forward(buffer: &TextBuffer, start_byte: usize, count: usize) -> usize {
    let total_lines = buffer.len_lines();
    let mut line = buffer.byte_to_line(start_byte);
    for _ in 0..count {
        if line + 1 >= total_lines {
            return clamp_normal_cursor(buffer, buffer.len_bytes());
        }
        // Skip any blank lines at/below cursor.
        while line < total_lines && is_blank_line(buffer, line) {
            line += 1;
        }
        // Skip non-blank lines until next blank line.
        while line < total_lines && !is_blank_line(buffer, line) {
            line += 1;
        }
    }
    if line >= total_lines {
        clamp_normal_cursor(buffer, buffer.len_bytes())
    } else {
        buffer.line_to_byte(line)
    }
}

/// Collect byte offsets of sentence starts across the buffer.
pub fn sentence_starts(buffer: &TextBuffer) -> Vec<usize> {
    let text = buffer.text();
    let bytes = text.as_bytes();
    let mut starts = Vec::new();
    let mut i = 0usize;

    // Skip leading whitespace.
    while i < bytes.len() && text[i..].chars().next().is_some_and(|c| c.is_whitespace()) {
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    if i < bytes.len() {
        starts.push(i);
    }

    while i < bytes.len() {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        let next_i = i + ch.len_utf8();

        if matches!(ch, '.' | '!' | '?') {
            // Consume trailing closing quotes/brackets.
            let mut j = next_i;
            while j < bytes.len() {
                let Some(c2) = text[j..].chars().next() else {
                    break;
                };
                if matches!(c2, '"' | '\'' | ')' | ']' | '”' | '’') {
                    j += c2.len_utf8();
                } else {
                    break;
                }
            }
            // Must be followed by whitespace or EOF to end a sentence.
            if j < bytes.len() && text[j..].chars().next().is_some_and(|c| c.is_whitespace()) {
                while j < bytes.len() && text[j..].chars().next().is_some_and(|c| c.is_whitespace())
                {
                    j += text[j..].chars().next().map_or(1, char::len_utf8);
                }
                if j < bytes.len() && starts.last().copied() != Some(j) {
                    starts.push(j);
                }
                i = j;
                continue;
            }
        } else if ch == '\n' {
            // Blank line starts a new sentence at the next non-whitespace char.
            let mut j = next_i;
            let mut saw_second_nl = false;
            while j < bytes.len() {
                let Some(c2) = text[j..].chars().next() else {
                    break;
                };
                if c2 == '\n' {
                    saw_second_nl = true;
                    j += 1;
                } else if c2.is_whitespace() {
                    j += c2.len_utf8();
                } else {
                    break;
                }
            }
            if saw_second_nl && j < bytes.len() && starts.last().copied() != Some(j) {
                starts.push(j);
                i = j;
                continue;
            }
        }

        i = next_i;
    }

    starts
}

fn move_sentence_forward(buffer: &TextBuffer, start_byte: usize, count: usize) -> usize {
    let starts = sentence_starts(buffer);
    let pos = starts.partition_point(|&s| s <= start_byte);
    let idx = pos + count - 1;
    if let Some(&target) = starts.get(idx) {
        target
    } else {
        clamp_normal_cursor(buffer, buffer.len_bytes())
    }
}

fn move_sentence_backward(buffer: &TextBuffer, start_byte: usize, count: usize) -> usize {
    let starts = sentence_starts(buffer);
    let pos = starts.partition_point(|&s| s < start_byte);
    if pos == 0 {
        return 0;
    }
    let idx = pos.saturating_sub(count);
    starts.get(idx).copied().unwrap_or(0)
}

fn find_char_on_line(
    buffer: &TextBuffer,
    start_byte: usize,
    kind: CharSearchKind,
    target_ch: char,
    count: usize,
    is_repeat: bool,
) -> Option<usize> {
    let line = buffer.byte_to_line(start_byte);
    let content = buffer.line_content_byte_range(line);
    let line_text = buffer.line_text(line);
    if line_text.is_empty() {
        return None;
    }
    let rel_byte = start_byte
        .saturating_sub(content.start)
        .min(line_text.len());
    let chars: Vec<(usize, char)> = line_text.char_indices().collect();
    let cur_idx = chars
        .iter()
        .position(|&(b, _)| b >= rel_byte)
        .unwrap_or(chars.len().saturating_sub(1));

    let mut remaining = count;

    match kind {
        CharSearchKind::FindForward => {
            for &(b, ch) in chars.iter().skip(cur_idx + 1) {
                if ch == target_ch {
                    remaining -= 1;
                    if remaining == 0 {
                        return Some(content.start + b);
                    }
                }
            }
            None
        }
        CharSearchKind::TillForward => {
            // On `;` repeat, skip 1 extra char if already sitting immediately before `target_ch`.
            let skip =
                if is_repeat && cur_idx + 1 < chars.len() && chars[cur_idx + 1].1 == target_ch {
                    cur_idx + 2
                } else {
                    cur_idx + 1
                };
            for i in skip..chars.len() {
                if chars[i].1 == target_ch {
                    remaining -= 1;
                    if remaining == 0 {
                        let before_idx = i.saturating_sub(1);
                        return Some(content.start + chars[before_idx].0);
                    }
                }
            }
            None
        }
        CharSearchKind::FindBackward => {
            for &(b, ch) in chars[..cur_idx].iter().rev() {
                if ch == target_ch {
                    remaining -= 1;
                    if remaining == 0 {
                        return Some(content.start + b);
                    }
                }
            }
            None
        }
        CharSearchKind::TillBackward => {
            let end_excl = if is_repeat && cur_idx > 0 && chars[cur_idx - 1].1 == target_ch {
                cur_idx - 1
            } else {
                cur_idx
            };
            for i in (0..end_excl).rev() {
                if chars[i].1 == target_ch {
                    remaining -= 1;
                    if remaining == 0 {
                        let after_idx = (i + 1).min(chars.len().saturating_sub(1));
                        return Some(content.start + chars[after_idx].0);
                    }
                }
            }
            None
        }
    }
}
