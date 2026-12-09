//! Pure Vim text-object resolution (`iw`/`aw`, `iW`/`aW`, `is`/`as`, `ip`/`ap`,
//! quotes `"`, `'`, `` ` ``, and paired delimiters `()`, `[]`, `{}`, `<>`).

use crate::buffer::TextBuffer;
use crate::vim::motions::sentence_starts;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObjectScope {
    Inner,
    Around,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObjectKind {
    Word,
    BigWord,
    Sentence,
    Paragraph,
    Quote(char),
    Pair(char, char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextObject {
    pub scope: TextObjectScope,
    pub kind: TextObjectKind,
}

impl TextObject {
    pub fn from_char(scope: TextObjectScope, ch: char) -> Option<Self> {
        let kind = match ch {
            'w' => TextObjectKind::Word,
            'W' => TextObjectKind::BigWord,
            's' => TextObjectKind::Sentence,
            'p' => TextObjectKind::Paragraph,
            '"' | '\'' | '`' => TextObjectKind::Quote(ch),
            '(' | ')' | 'b' => TextObjectKind::Pair('(', ')'),
            '[' | ']' => TextObjectKind::Pair('[', ']'),
            '{' | '}' | 'B' => TextObjectKind::Pair('{', '}'),
            '<' | '>' => TextObjectKind::Pair('<', '>'),
            _ => return None,
        };
        Some(Self { scope, kind })
    }
}

/// Resolved text object byte range plus whether it is linewise (e.g., `ip`/`ap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextObjectRange {
    pub range: Range<usize>,
    pub linewise: bool,
}

/// Resolve `obj` around `cursor_byte`, repeated `count` times (e.g. `2i(` expands to outer pair).
pub fn resolve_text_object(
    buffer: &TextBuffer,
    cursor_byte: usize,
    obj: TextObject,
    count: usize,
) -> Option<TextObjectRange> {
    let count = count.max(1);
    let cursor_byte = buffer.clamp_to_char_boundary(cursor_byte);

    match obj.kind {
        TextObjectKind::Word => resolve_word_object(buffer, cursor_byte, obj.scope, false, count),
        TextObjectKind::BigWord => resolve_word_object(buffer, cursor_byte, obj.scope, true, count),
        TextObjectKind::Sentence => resolve_sentence_object(buffer, cursor_byte, obj.scope, count),
        TextObjectKind::Paragraph => {
            resolve_paragraph_object(buffer, cursor_byte, obj.scope, count)
        }
        TextObjectKind::Quote(q) => resolve_quote_object(buffer, cursor_byte, obj.scope, q),
        TextObjectKind::Pair(open, close) => {
            resolve_pair_object(buffer, cursor_byte, obj.scope, open, close, count)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Space,
    Word,
    Punct,
}

fn word_class(ch: char, big_word: bool) -> WordClass {
    if ch.is_whitespace() && ch != '\n' {
        WordClass::Space
    } else if big_word || ch.is_alphanumeric() || ch == '_' {
        WordClass::Word
    } else {
        WordClass::Punct
    }
}

fn resolve_word_object(
    buffer: &TextBuffer,
    cursor_byte: usize,
    scope: TextObjectScope,
    big_word: bool,
    count: usize,
) -> Option<TextObjectRange> {
    let line = buffer.byte_to_line(cursor_byte);
    let content = buffer.line_content_byte_range(line);
    if content.is_empty() {
        return None;
    }

    let rope = buffer.rope();
    let line_start_char = rope.byte_to_char(content.start);
    let line_end_char = rope.byte_to_char(content.end);
    let mut cur = rope.byte_to_char(cursor_byte);
    if cur >= line_end_char {
        cur = line_end_char.saturating_sub(1);
    }

    let cls = word_class(rope.char(cur), big_word);

    let mut start = cur;
    while start > line_start_char && word_class(rope.char(start - 1), big_word) == cls {
        start -= 1;
    }
    let mut end = cur + 1;
    while end < line_end_char && word_class(rope.char(end), big_word) == cls {
        end += 1;
    }

    match scope {
        TextObjectScope::Inner => {
            // For `count > 1`, alternate absorbing following whitespace / word runs on the line.
            for _ in 1..count {
                if end >= line_end_char {
                    break;
                }
                let next_cls = word_class(rope.char(end), big_word);
                while end < line_end_char && word_class(rope.char(end), big_word) == next_cls {
                    end += 1;
                }
            }
        }
        TextObjectScope::Around => {
            if cls == WordClass::Space {
                // Include following word.
                if end < line_end_char {
                    let next_cls = word_class(rope.char(end), big_word);
                    while end < line_end_char && word_class(rope.char(end), big_word) == next_cls {
                        end += 1;
                    }
                }
            } else {
                // Prefer trailing spaces; if none at EOL, take leading spaces.
                let mut trailing = end;
                while trailing < line_end_char
                    && word_class(rope.char(trailing), big_word) == WordClass::Space
                {
                    trailing += 1;
                }
                if trailing > end {
                    end = trailing;
                } else {
                    while start > line_start_char
                        && word_class(rope.char(start - 1), big_word) == WordClass::Space
                    {
                        start -= 1;
                    }
                }
            }

            for _ in 1..count {
                if end >= line_end_char {
                    break;
                }
                let next_cls = word_class(rope.char(end), big_word);
                while end < line_end_char && word_class(rope.char(end), big_word) == next_cls {
                    end += 1;
                }
                while end < line_end_char
                    && word_class(rope.char(end), big_word) == WordClass::Space
                {
                    end += 1;
                }
            }
        }
    }

    Some(TextObjectRange {
        range: rope.char_to_byte(start)..rope.char_to_byte(end),
        linewise: false,
    })
}

fn resolve_sentence_object(
    buffer: &TextBuffer,
    cursor_byte: usize,
    scope: TextObjectScope,
    count: usize,
) -> Option<TextObjectRange> {
    if buffer.is_empty() {
        return None;
    }
    let starts = sentence_starts(buffer);
    if starts.is_empty() {
        return None;
    }

    let text = buffer.text();
    let idx = starts
        .partition_point(|&s| s <= cursor_byte)
        .saturating_sub(1);
    let start = starts[idx];
    let end_idx = (idx + count).min(starts.len());
    let next_start = starts.get(end_idx).copied().unwrap_or(text.len());

    // Trim trailing whitespace before next_start to get inner sentence end.
    let mut inner_end = next_start;
    while inner_end > start {
        let prev = text[..inner_end].chars().next_back()?;
        if prev.is_whitespace() {
            inner_end -= prev.len_utf8();
        } else {
            break;
        }
    }

    let range = match scope {
        TextObjectScope::Inner => start..inner_end.max(start),
        TextObjectScope::Around => {
            // Include trailing horizontal spaces up to next sentence on same paragraph,
            // or leading spaces if at end of paragraph.
            let trailing = &text[inner_end..next_start];
            if !trailing.is_empty() && !trailing.contains('\n') {
                start..next_start
            } else {
                let mut around_start = start;
                while around_start > 0 {
                    let prev = text[..around_start].chars().next_back()?;
                    if prev == ' ' || prev == '\t' {
                        around_start -= prev.len_utf8();
                    } else {
                        break;
                    }
                }
                around_start..inner_end.max(around_start)
            }
        }
    };

    if range.is_empty() {
        None
    } else {
        Some(TextObjectRange {
            range,
            linewise: false,
        })
    }
}

fn resolve_paragraph_object(
    buffer: &TextBuffer,
    cursor_byte: usize,
    scope: TextObjectScope,
    count: usize,
) -> Option<TextObjectRange> {
    let total_lines = buffer.len_lines();
    if total_lines == 0 {
        return None;
    }
    let cur_line = buffer.byte_to_line(cursor_byte);
    let is_blank = |l: usize| buffer.line_text(l).trim().is_empty();
    let on_blank = is_blank(cur_line);

    let mut start_line = cur_line;
    while start_line > 0 && is_blank(start_line - 1) == on_blank {
        start_line -= 1;
    }
    let mut end_line = cur_line;
    while end_line + 1 < total_lines && is_blank(end_line + 1) == on_blank {
        end_line += 1;
    }

    match scope {
        TextObjectScope::Inner => {
            for _ in 1..count {
                if end_line + 1 >= total_lines {
                    break;
                }
                let next_blank = is_blank(end_line + 1);
                while end_line + 1 < total_lines && is_blank(end_line + 1) == next_blank {
                    end_line += 1;
                }
            }
        }
        TextObjectScope::Around => {
            for step in 0..count {
                if !on_blank {
                    // Prefer trailing blank lines; if none on first step, absorb leading blank lines.
                    let mut trailing = end_line;
                    while trailing + 1 < total_lines && is_blank(trailing + 1) {
                        trailing += 1;
                    }
                    if trailing > end_line {
                        end_line = trailing;
                    } else if step == 0 {
                        while start_line > 0 && is_blank(start_line - 1) {
                            start_line -= 1;
                        }
                    }
                } else {
                    // On blank lines: include the following non-blank paragraph.
                    while end_line + 1 < total_lines && !is_blank(end_line + 1) {
                        end_line += 1;
                    }
                }
                if step + 1 < count && end_line + 1 < total_lines {
                    let next_blank = is_blank(end_line + 1);
                    while end_line + 1 < total_lines && is_blank(end_line + 1) == next_blank {
                        end_line += 1;
                    }
                }
            }
        }
    }

    let start_byte = buffer.line_byte_range(start_line).start;
    let end_byte = buffer.line_byte_range(end_line).end;

    Some(TextObjectRange {
        range: start_byte..end_byte,
        linewise: true,
    })
}

fn resolve_quote_object(
    buffer: &TextBuffer,
    cursor_byte: usize,
    scope: TextObjectScope,
    quote: char,
) -> Option<TextObjectRange> {
    let line = buffer.byte_to_line(cursor_byte);
    let content = buffer.line_content_byte_range(line);
    let text = buffer.line_text(line);
    let rel_cursor = cursor_byte.saturating_sub(content.start);

    // Collect unescaped quote positions on the current line.
    let mut positions: Vec<usize> = Vec::new();
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            positions.push(idx);
        }
    }

    if positions.len() < 2 {
        return None;
    }

    // Pair quotes left-to-right; find the pair enclosing cursor, or the first pair to the right.
    let mut chosen: Option<(usize, usize)> = None;
    for &[open, close] in positions.as_chunks::<2>().0 {
        if rel_cursor >= open && rel_cursor <= close {
            chosen = Some((open, close));
            break;
        }
        if rel_cursor < open && chosen.is_none() {
            chosen = Some((open, close));
        }
    }

    let (open, close) = chosen?;
    let q_len = quote.len_utf8();
    let range = match scope {
        TextObjectScope::Inner => (content.start + open + q_len)..(content.start + close),
        TextObjectScope::Around => (content.start + open)..(content.start + close + q_len),
    };

    Some(TextObjectRange {
        range,
        linewise: false,
    })
}

fn resolve_pair_object(
    buffer: &TextBuffer,
    cursor_byte: usize,
    scope: TextObjectScope,
    open_ch: char,
    close_ch: char,
    count: usize,
) -> Option<TextObjectRange> {
    let rope = buffer.rope();
    let total = rope.len_chars();
    if total == 0 {
        return None;
    }

    let mut cur_char = rope.byte_to_char(cursor_byte).min(total.saturating_sub(1));

    // If cursor is on an opening delimiter, start inside it; if on closing delimiter, match it.
    let mut search_left_start = cur_char;
    let mut need_open = count;

    // First, try finding an enclosing pair (searching backwards for unmatched `open_ch`).
    let mut open_idx = None;
    if rope.char(cur_char) == open_ch {
        if count == 1 {
            open_idx = Some(cur_char);
        } else {
            need_open = count - 1;
            search_left_start = cur_char;
        }
    } else if rope.char(cur_char) == close_ch {
        // Count this closing delimiter as part of the innermost pair.
        search_left_start = cur_char;
    }

    if open_idx.is_none() {
        let mut depth = 0usize;
        let mut i = search_left_start;
        while i > 0 {
            i -= 1;
            let ch = rope.char(i);
            if ch == close_ch {
                depth += 1;
            } else if ch == open_ch {
                if depth == 0 {
                    need_open -= 1;
                    if need_open == 0 {
                        open_idx = Some(i);
                        break;
                    }
                } else {
                    depth -= 1;
                }
            }
        }
    }

    // If not inside a pair, look forward on the current line for the next `open_ch` (Vim behavior).
    if open_idx.is_none() && count == 1 {
        let cur_line = buffer.byte_to_line(cursor_byte);
        let line_end_char = rope.byte_to_char(buffer.line_content_byte_range(cur_line).end);
        while cur_char < line_end_char {
            if rope.char(cur_char) == open_ch {
                open_idx = Some(cur_char);
                break;
            }
            cur_char += 1;
        }
    }

    let open_char_idx = open_idx?;

    // Find matching closing delimiter forward.
    let mut depth = 1usize;
    let mut close_char_idx = None;
    let mut j = open_char_idx + 1;
    while j < total {
        let ch = rope.char(j);
        if ch == open_ch {
            depth += 1;
        } else if ch == close_ch {
            depth -= 1;
            if depth == 0 {
                close_char_idx = Some(j);
                break;
            }
        }
        j += 1;
    }

    let close_char_idx = close_char_idx?;
    let range = match scope {
        TextObjectScope::Inner => {
            rope.char_to_byte(open_char_idx + 1)..rope.char_to_byte(close_char_idx)
        }
        TextObjectScope::Around => {
            rope.char_to_byte(open_char_idx)..rope.char_to_byte(close_char_idx + 1)
        }
    };

    Some(TextObjectRange {
        range,
        linewise: false,
    })
}
