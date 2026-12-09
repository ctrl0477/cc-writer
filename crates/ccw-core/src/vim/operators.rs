//! Pure Vim operator execution over [`TextBuffer`] and [`RegisterStore`].

use crate::buffer::TextBuffer;
use crate::vim::motions::{
    byte_offset_to_char_col, clamp_normal_cursor, first_non_blank_on_line, line_char_col_to_byte,
};
use crate::vim::registers::{RegisterContent, RegisterKind, RegisterStore};
use std::ops::Range;

/// Vim operators that compose with motions, text objects, or Visual selections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    ToggleCase,
    Lowercase,
    Uppercase,
    Reflow,
}

impl Operator {
    pub fn modifies_buffer(self) -> bool {
        !matches!(self, Self::Yank)
    }
}

/// Result of applying an operator.
#[derive(Debug, Clone, Default)]
pub struct OperatorOutcome {
    /// New cursor byte offset after the operation.
    pub cursor: usize,
    /// Whether the editor should enter Insert mode (true for `Change`).
    pub enter_insert: bool,
    /// Optional clipboard payload when targeting `+` or `*`.
    pub clipboard_write: Option<String>,
}

/// Inclusive rectangular selection for Visual Block (`Ctrl+V`) mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualBlockRect {
    pub start_line: usize,
    pub end_line: usize,
    pub start_col: usize,
    pub end_col: usize,
}

impl VisualBlockRect {
    pub fn from_offsets(buffer: &TextBuffer, anchor: usize, head: usize) -> Self {
        let l1 = buffer.byte_to_line(anchor);
        let l2 = buffer.byte_to_line(head);
        let c1 = byte_offset_to_char_col(buffer, anchor);
        let c2 = byte_offset_to_char_col(buffer, head);
        Self {
            start_line: l1.min(l2),
            end_line: l1.max(l2),
            start_col: c1.min(c2),
            end_col: c1.max(c2),
        }
    }

    /// Return `(line_idx, byte_range)` for every line in this block that intersects the columns.
    pub fn line_byte_ranges(&self, buffer: &TextBuffer) -> Vec<(usize, Range<usize>)> {
        let mut out = Vec::with_capacity(self.end_line.saturating_sub(self.start_line) + 1);
        let last_line = buffer.len_lines().saturating_sub(1);
        for line in self.start_line..=self.end_line.min(last_line) {
            let content = buffer.line_content_byte_range(line);
            let rope = buffer.rope();
            let line_start_char = rope.byte_to_char(content.start);
            let line_end_char = rope.byte_to_char(content.end);
            let line_len_chars = line_end_char - line_start_char;
            if self.start_col < line_len_chars {
                let s_char = line_start_char + self.start_col;
                let e_char = (line_start_char + self.end_col + 1).min(line_end_char);
                let s_byte = rope.char_to_byte(s_char);
                let e_byte = rope.char_to_byte(e_char);
                out.push((line, s_byte..e_byte));
            } else {
                out.push((line, content.end..content.end));
            }
        }
        out
    }
}

/// Apply `op` to `range` (either `linewise` or charwise).
///
/// For `Operator::Change`, this begins an edit group so the deletion plus subsequent
/// Insert typing undo together as a single atomic step.
#[allow(clippy::too_many_arguments)]
pub fn apply_operator(
    buffer: &mut TextBuffer,
    registers: &mut RegisterStore,
    op: Operator,
    range: Range<usize>,
    linewise: bool,
    reg: Option<char>,
    indent_width: usize,
    reflow_width: usize,
) -> OperatorOutcome {
    let start = buffer.clamp_to_char_boundary(range.start);
    let end = buffer.clamp_to_char_boundary(range.end).max(start);

    match op {
        Operator::Yank => {
            let text = buffer.slice_bytes(start..end);
            let content = if linewise {
                RegisterContent::linewise(text)
            } else {
                RegisterContent::charwise(text)
            };
            let clipboard_write = registers.write_yank(reg, content);
            OperatorOutcome {
                cursor: clamp_normal_cursor(buffer, start),
                enter_insert: false,
                clipboard_write,
            }
        }
        Operator::Delete => {
            if start == end && !linewise {
                return OperatorOutcome {
                    cursor: clamp_normal_cursor(buffer, start),
                    enter_insert: false,
                    clipboard_write: None,
                };
            }
            let text = buffer.slice_bytes(start..end);
            let content = if linewise {
                RegisterContent::linewise(text)
            } else {
                RegisterContent::charwise(text)
            };
            let clipboard_write = registers.write_delete(reg, content);

            let delete_range = if linewise {
                // If deleting through EOF and there is a preceding newline, strip it too
                // so `dd` on the final line removes the line cleanly without leaving an empty tail.
                if end == buffer.len_bytes()
                    && start > 0
                    && buffer.slice_bytes(start - 1..start) == "\n"
                {
                    (start - 1)..end
                } else {
                    start..end
                }
            } else {
                start..end
            };

            buffer.end_edit_group();
            buffer.replace_range(delete_range.clone(), "");

            let cursor = if linewise {
                let target_line = buffer.byte_to_line(delete_range.start.min(buffer.len_bytes()));
                first_non_blank_on_line(buffer, target_line)
            } else {
                clamp_normal_cursor(buffer, delete_range.start)
            };
            buffer.set_cursor(cursor);

            OperatorOutcome {
                cursor,
                enter_insert: false,
                clipboard_write,
            }
        }
        Operator::Change => {
            let text = buffer.slice_bytes(start..end);
            let content = if linewise {
                RegisterContent::linewise(text)
            } else {
                RegisterContent::charwise(text)
            };
            let clipboard_write = registers.write_delete(reg, content);

            buffer.end_edit_group();
            buffer.begin_edit_group();

            let cursor = if linewise {
                // Keep the line (and leading whitespace of the first changed line), deleting
                // all lines spanned except the final newline.
                let first_line = buffer.byte_to_line(start);
                let first_line_text = buffer.line_text(first_line);
                let indent: String = first_line_text
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();

                let keep_trailing_nl = end > start && buffer.slice_bytes(end - 1..end) == "\n";
                let replace_end = if keep_trailing_nl { end - 1 } else { end };
                buffer.replace_range(start..replace_end, &indent);
                start + indent.len()
            } else {
                buffer.replace_range(start..end, "");
                start
            };

            buffer.set_cursor(cursor);
            OperatorOutcome {
                cursor,
                enter_insert: true,
                clipboard_write,
            }
        }
        Operator::Indent | Operator::Outdent => {
            let (first_line, last_line) = line_span_for_range(buffer, start..end, linewise);
            let indent_str = " ".repeat(indent_width.max(1));
            buffer.end_edit_group();
            buffer.begin_edit_group();
            for line_idx in first_line..=last_line {
                let content = buffer.line_content_byte_range(line_idx);
                if content.is_empty() {
                    continue;
                }
                if op == Operator::Indent {
                    buffer.replace_range(content.start..content.start, &indent_str);
                } else {
                    let line_text = buffer.line_text(line_idx);
                    let mut remove_bytes = 0usize;
                    if line_text.starts_with('\t') {
                        remove_bytes = 1;
                    } else {
                        for ch in line_text.chars().take(indent_width.max(1)) {
                            if ch == ' ' {
                                remove_bytes += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    if remove_bytes > 0 {
                        buffer.replace_range(content.start..(content.start + remove_bytes), "");
                    }
                }
            }
            buffer.end_edit_group();
            let cursor = first_non_blank_on_line(buffer, first_line);
            buffer.set_cursor(cursor);
            OperatorOutcome {
                cursor,
                enter_insert: false,
                clipboard_write: None,
            }
        }
        Operator::ToggleCase | Operator::Lowercase | Operator::Uppercase => {
            if start < end {
                let slice = buffer.slice_bytes(start..end);
                let transformed = transform_case(&slice, op);
                buffer.end_edit_group();
                buffer.replace_range(start..end, &transformed);
            }
            let cursor = clamp_normal_cursor(buffer, start);
            buffer.set_cursor(cursor);
            OperatorOutcome {
                cursor,
                enter_insert: false,
                clipboard_write: None,
            }
        }
        Operator::Reflow => {
            let (first_line, last_line) = line_span_for_range(buffer, start..end, true);
            let range_start = buffer.line_byte_range(first_line).start;
            let range_end = buffer.line_content_byte_range(last_line).end;
            let original = buffer.slice_bytes(range_start..range_end);
            let reflowed = reflow_prose(&original, reflow_width.max(20));
            if reflowed != original {
                buffer.end_edit_group();
                buffer.replace_range(range_start..range_end, &reflowed);
            }
            let cursor = first_non_blank_on_line(buffer, first_line);
            buffer.set_cursor(cursor);
            OperatorOutcome {
                cursor,
                enter_insert: false,
                clipboard_write: None,
            }
        }
    }
}

/// Join `count` lines starting from `cursor_line` (`J` inserts single spaces, `gJ` raw concat).
pub fn join_lines(buffer: &mut TextBuffer, count: usize, preserve_spaces: bool) -> usize {
    let start_line = buffer.byte_to_line(buffer.cursor());
    let total_lines = buffer.len_lines();
    if start_line + 1 >= total_lines {
        return clamp_normal_cursor(buffer, buffer.cursor());
    }
    // `J` and `1J` and `2J` all join 2 lines; `3J` joins 3 lines.
    let lines_to_join = count.max(2);
    let end_line = (start_line + lines_to_join - 1).min(total_lines - 1);

    let start_byte = buffer.line_content_byte_range(start_line).start;
    let end_byte = buffer.line_content_byte_range(end_line).end;

    let mut joined = buffer.line_text(start_line);
    let mut final_cursor_rel = joined.len();

    for line_idx in (start_line + 1)..=end_line {
        let next = buffer.line_text(line_idx);
        if preserve_spaces {
            final_cursor_rel = joined.len();
            joined.push_str(&next);
        } else {
            let trimmed = next.trim_start();
            if trimmed.is_empty() {
                final_cursor_rel = joined.len();
                continue;
            }
            if joined.is_empty() {
                final_cursor_rel = 0;
                joined.push_str(trimmed);
            } else if joined.ends_with(' ') || joined.ends_with('\t') {
                final_cursor_rel = joined.len();
                joined.push_str(trimmed);
            } else {
                final_cursor_rel = joined.len();
                joined.push(' ');
                joined.push_str(trimmed);
            }
        }
    }

    buffer.end_edit_group();
    buffer.replace_range(start_byte..end_byte, &joined);
    let cursor = clamp_normal_cursor(buffer, start_byte + final_cursor_rel);
    buffer.set_cursor(cursor);
    cursor
}

/// Put (paste) register contents `after` (`p`) or before (`P`) the cursor `count` times.
pub fn put_register(
    buffer: &mut TextBuffer,
    content: &RegisterContent,
    after: bool,
    count: usize,
) -> usize {
    if content.is_empty() {
        return clamp_normal_cursor(buffer, buffer.cursor());
    }
    let count = count.max(1);
    let cur = clamp_normal_cursor(buffer, buffer.cursor());

    buffer.end_edit_group();

    match content.kind {
        RegisterKind::Linewise => {
            let line = buffer.byte_to_line(cur);
            let mut payload = content.text.repeat(count);
            if !payload.ends_with('\n') {
                payload.push('\n');
            }
            let payload_no_trailing = payload.strip_suffix('\n').unwrap_or(&payload);

            let inserted_line = if after {
                let full_line = buffer.line_byte_range(line);
                let content_line = buffer.line_content_byte_range(line);
                if full_line.end > content_line.end {
                    // Current line already ends with '\n'.
                    buffer.replace_range(full_line.end..full_line.end, &payload);
                } else {
                    // Last line without trailing newline: insert `\n` + payload without trailing `\n`.
                    let to_insert = format!("\n{payload_no_trailing}");
                    buffer.replace_range(content_line.end..content_line.end, &to_insert);
                }
                line + 1
            } else {
                let line_start = buffer.line_byte_range(line).start;
                buffer.replace_range(line_start..line_start, &payload);
                line
            };

            let cursor = first_non_blank_on_line(buffer, inserted_line);
            buffer.set_cursor(cursor);
            cursor
        }
        RegisterKind::Charwise => {
            let payload = content.text.repeat(count);
            let line = buffer.byte_to_line(cur);
            let line_content = buffer.line_content_byte_range(line);
            let insert_at = if after && cur < line_content.end {
                buffer.next_char_boundary(cur)
            } else {
                cur
            };
            buffer.replace_range(insert_at..insert_at, &payload);
            let end_pos = insert_at + payload.len();
            let cursor = if payload.is_empty() {
                clamp_normal_cursor(buffer, insert_at)
            } else {
                clamp_normal_cursor(buffer, buffer.prev_char_boundary(end_pos))
            };
            buffer.set_cursor(cursor);
            cursor
        }
        RegisterKind::Blockwise => {
            let start_line = buffer.byte_to_line(cur);
            let base_col = byte_offset_to_char_col(buffer, cur);
            let line_content = buffer.line_content_byte_range(start_line);
            let insert_col = if after && cur < line_content.end {
                base_col + 1
            } else {
                base_col
            };

            buffer.begin_edit_group();
            for (idx, block_row) in content.block_lines.iter().enumerate() {
                let target_line = start_line + idx;
                while buffer.len_lines() <= target_line {
                    let eof = buffer.len_bytes();
                    buffer.replace_range(eof..eof, "\n");
                }
                let row_content = buffer.line_content_byte_range(target_line);
                let row_chars = buffer.rope().byte_to_char(row_content.end)
                    - buffer.rope().byte_to_char(row_content.start);
                let repeated = block_row.repeat(count);
                if row_chars < insert_col {
                    let padding = " ".repeat(insert_col - row_chars);
                    let to_insert = format!("{padding}{repeated}");
                    buffer.replace_range(row_content.end..row_content.end, &to_insert);
                } else {
                    let insert_byte = line_char_col_to_byte(buffer, target_line, insert_col, false);
                    buffer.replace_range(insert_byte..insert_byte, &repeated);
                }
            }
            buffer.end_edit_group();
            let cursor = line_char_col_to_byte(buffer, start_line, insert_col, true);
            buffer.set_cursor(cursor);
            cursor
        }
    }
}

/// Replace `count` characters starting at `cursor` on the current line with `ch` (`r{ch}`).
pub fn replace_chars_inline(buffer: &mut TextBuffer, ch: char, count: usize) -> Option<usize> {
    let count = count.max(1);
    let start = clamp_normal_cursor(buffer, buffer.cursor());
    let line = buffer.byte_to_line(start);
    let content = buffer.line_content_byte_range(line);
    if content.is_empty() {
        return None;
    }

    let rope = buffer.rope();
    let start_char = rope.byte_to_char(start);
    let line_end_char = rope.byte_to_char(content.end);
    if start_char + count > line_end_char {
        // Vim aborts `Nr{c}` if fewer than `N` characters remain on the line.
        return None;
    }

    let end_byte = rope.char_to_byte(start_char + count);
    let replacement: String = std::iter::repeat_n(ch, count).collect();
    buffer.end_edit_group();
    buffer.replace_range(start..end_byte, &replacement);

    let last_replaced = start + replacement.len() - ch.len_utf8();
    let cursor = clamp_normal_cursor(buffer, last_replaced);
    buffer.set_cursor(cursor);
    Some(cursor)
}

/// Apply an operator over a Visual Block (`Ctrl+V`) rectangular region.
pub fn apply_visual_block_operator(
    buffer: &mut TextBuffer,
    registers: &mut RegisterStore,
    op: Operator,
    rect: VisualBlockRect,
    reg: Option<char>,
    indent_width: usize,
) -> OperatorOutcome {
    let line_ranges = rect.line_byte_ranges(buffer);

    match op {
        Operator::Yank => {
            let block_lines: Vec<String> = line_ranges
                .iter()
                .map(|(_, r)| buffer.slice_bytes(r.clone()))
                .collect();
            let clipboard_write =
                registers.write_yank(reg, RegisterContent::blockwise(block_lines));
            let cursor = line_char_col_to_byte(buffer, rect.start_line, rect.start_col, true);
            buffer.set_cursor(cursor);
            OperatorOutcome {
                cursor,
                enter_insert: false,
                clipboard_write,
            }
        }
        Operator::Delete | Operator::Change => {
            let block_lines: Vec<String> = line_ranges
                .iter()
                .map(|(_, r)| buffer.slice_bytes(r.clone()))
                .collect();
            let clipboard_write =
                registers.write_delete(reg, RegisterContent::blockwise(block_lines));

            buffer.end_edit_group();
            buffer.begin_edit_group();
            // Apply from bottom line upward so byte offsets on earlier lines stay valid.
            for (_, r) in line_ranges.iter().rev() {
                if !r.is_empty() {
                    buffer.replace_range(r.clone(), "");
                }
            }
            if op == Operator::Delete {
                buffer.end_edit_group();
            }

            let cursor = line_char_col_to_byte(
                buffer,
                rect.start_line,
                rect.start_col,
                op == Operator::Delete,
            );
            buffer.set_cursor(cursor);
            OperatorOutcome {
                cursor,
                enter_insert: op == Operator::Change,
                clipboard_write,
            }
        }
        Operator::ToggleCase | Operator::Lowercase | Operator::Uppercase => {
            buffer.end_edit_group();
            buffer.begin_edit_group();
            for (_, r) in line_ranges.iter().rev() {
                if !r.is_empty() {
                    let s = buffer.slice_bytes(r.clone());
                    let transformed = transform_case(&s, op);
                    buffer.replace_range(r.clone(), &transformed);
                }
            }
            buffer.end_edit_group();
            let cursor = line_char_col_to_byte(buffer, rect.start_line, rect.start_col, true);
            buffer.set_cursor(cursor);
            OperatorOutcome {
                cursor,
                enter_insert: false,
                clipboard_write: None,
            }
        }
        Operator::Indent | Operator::Outdent | Operator::Reflow => {
            let start = buffer.line_byte_range(rect.start_line).start;
            let end = buffer.line_byte_range(rect.end_line).end;
            apply_operator(
                buffer,
                registers,
                op,
                start..end,
                true,
                reg,
                indent_width,
                80,
            )
        }
    }
}

/// Replace every character inside a Visual Block with `ch`.
pub fn replace_visual_block(buffer: &mut TextBuffer, rect: VisualBlockRect, ch: char) -> usize {
    let line_ranges = rect.line_byte_ranges(buffer);
    buffer.end_edit_group();
    buffer.begin_edit_group();
    for (_, r) in line_ranges.iter().rev() {
        if !r.is_empty() {
            let char_count = buffer.slice_bytes(r.clone()).chars().count();
            let repl: String = std::iter::repeat_n(ch, char_count).collect();
            buffer.replace_range(r.clone(), &repl);
        }
    }
    buffer.end_edit_group();
    let cursor = line_char_col_to_byte(buffer, rect.start_line, rect.start_col, true);
    buffer.set_cursor(cursor);
    cursor
}

/// Apply inserted text from Visual Block `I` / `A` across the remaining lines `start_line+1..=end_line`.
pub fn replicate_visual_block_insert(
    buffer: &mut TextBuffer,
    rect: VisualBlockRect,
    inserted: &str,
    append: bool,
) {
    if inserted.is_empty() || rect.end_line <= rect.start_line {
        return;
    }
    let last_line = buffer.len_lines().saturating_sub(1);
    let target_col = if append {
        rect.end_col + 1
    } else {
        rect.start_col
    };

    for line in ((rect.start_line + 1)..=rect.end_line.min(last_line)).rev() {
        let content = buffer.line_content_byte_range(line);
        let row_chars =
            buffer.rope().byte_to_char(content.end) - buffer.rope().byte_to_char(content.start);
        if append && row_chars < rect.end_col {
            // Skip shorter lines on block append if they don't reach the block column,
            // or pad if needed; matching Vim, append at EOL when shorter or target_col when wide enough.
            if row_chars < rect.start_col {
                continue;
            }
            buffer.replace_range(content.end..content.end, inserted);
        } else if !append && row_chars < rect.start_col {
            continue;
        } else {
            let insert_byte = line_char_col_to_byte(buffer, line, target_col, false);
            buffer.replace_range(insert_byte..insert_byte, inserted);
        }
    }
}

fn line_span_for_range(buffer: &TextBuffer, range: Range<usize>, linewise: bool) -> (usize, usize) {
    let first = buffer.byte_to_line(range.start);
    let end_probe = if linewise && range.end > range.start {
        buffer.prev_char_boundary(range.end)
    } else {
        range.end
    };
    let last = buffer.byte_to_line(end_probe).max(first);
    (first, last)
}

fn transform_case(input: &str, op: Operator) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match op {
            Operator::Lowercase => {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            Operator::Uppercase => {
                for uc in ch.to_uppercase() {
                    out.push(uc);
                }
            }
            Operator::ToggleCase => {
                if ch.is_uppercase() {
                    for lc in ch.to_lowercase() {
                        out.push(lc);
                    }
                } else if ch.is_lowercase() {
                    for uc in ch.to_uppercase() {
                        out.push(uc);
                    }
                } else {
                    out.push(ch);
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Reflow prose paragraphs to `max_width` columns (`gq`), preserving blank lines
/// and simple leading indentation / blockquote prefixes.
pub fn reflow_prose(text: &str, max_width: usize) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out_blocks: Vec<String> = Vec::new();
    let mut current_para: Vec<&str> = Vec::new();

    let flush_para = |para: &mut Vec<&str>, out: &mut Vec<String>| {
        if para.is_empty() {
            return;
        }
        let first = para[0];
        let prefix = extract_prose_prefix(first);
        let words: Vec<&str> = para
            .iter()
            .flat_map(|line| {
                let stripped = line.strip_prefix(&prefix).unwrap_or(line);
                stripped.split_whitespace()
            })
            .collect();

        if words.is_empty() {
            out.push(prefix.trim_end().to_string());
            para.clear();
            return;
        }

        let prefix_len = prefix.chars().count();
        let mut built = String::new();
        let mut cur_line = String::from(&prefix);
        let mut cur_len = prefix_len;
        let mut words_on_line = 0usize;

        for word in words {
            let wlen = word.chars().count();
            if words_on_line == 0 {
                cur_line.push_str(word);
                cur_len += wlen;
                words_on_line = 1;
            } else if cur_len + 1 + wlen <= max_width {
                cur_line.push(' ');
                cur_line.push_str(word);
                cur_len += 1 + wlen;
                words_on_line += 1;
            } else {
                built.push_str(&cur_line);
                built.push('\n');
                cur_line.clear();
                cur_line.push_str(&prefix);
                cur_line.push_str(word);
                cur_len = prefix_len + wlen;
                words_on_line = 1;
            }
        }
        built.push_str(&cur_line);
        out.push(built);
        para.clear();
    };

    for line in lines {
        if line.trim().is_empty() {
            flush_para(&mut current_para, &mut out_blocks);
            out_blocks.push(String::new());
        } else {
            current_para.push(line);
        }
    }
    flush_para(&mut current_para, &mut out_blocks);

    out_blocks.join("\n")
}

fn extract_prose_prefix(line: &str) -> String {
    let mut prefix = String::new();
    let mut rest = line;
    // Preserve leading spaces/tabs and blockquote markers (`> `).
    while let Some(ch) = rest.chars().next() {
        if ch == ' ' || ch == '\t' || ch == '>' {
            prefix.push(ch);
            rest = &rest[ch.len_utf8()..];
        } else {
            break;
        }
    }
    prefix
}
