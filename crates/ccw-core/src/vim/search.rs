//! Incremental forward/backward search (`/` / `?`, `n` / `N`, `*` / `#`, `:noh`)
//! and Ex substitution (`:s`, `:%s`, `:'<,'>s` with `g`, `i`, `c` flags).

use crate::buffer::TextBuffer;
use regex::{Regex, RegexBuilder};
use std::collections::HashSet;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchDirection {
    #[default]
    Forward,
    Backward,
}

/// Persistent search state + revision-keyed match cache.
#[derive(Debug, Clone, Default)]
pub struct SearchState {
    pub pattern: String,
    pub direction: SearchDirection,
    pub highlight_active: bool,
    pub history: Vec<String>,
    cached_revision: u64,
    cached_pattern: String,
    matches: Vec<Range<usize>>,
}

/// Result of jumping to the next/previous match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchJump {
    pub range: Range<usize>,
    pub wrapped: bool,
    pub match_index: usize,
    pub total_matches: usize,
}

impl SearchState {
    pub fn new() -> Self {
        Self {
            cached_revision: u64::MAX,
            ..Self::default()
        }
    }

    pub fn push_history(&mut self, pattern: &str) {
        if pattern.is_empty() {
            return;
        }
        if self.history.last().map(String::as_str) != Some(pattern) {
            self.history.push(pattern.to_string());
        }
    }

    pub fn clear_highlight(&mut self) {
        self.highlight_active = false;
    }

    /// Ensure cached matches correspond to `(buffer.revision(), pattern)`.
    pub fn sync_matches(&mut self, buffer: &TextBuffer, pattern: &str) -> &[Range<usize>] {
        let rev = buffer.revision();
        if self.cached_revision == rev && self.cached_pattern == pattern {
            return &self.matches;
        }
        self.cached_revision = rev;
        self.cached_pattern = pattern.to_string();
        self.matches = find_all_matches(buffer, pattern, false);
        &self.matches
    }

    /// Currently highlighted match ranges (empty when `:noh` was executed or no pattern exists).
    pub fn highlighted_matches(&mut self, buffer: &TextBuffer) -> &[Range<usize>] {
        if !self.highlight_active || self.pattern.is_empty() {
            return &[];
        }
        let pat = self.pattern.clone();
        self.sync_matches(buffer, &pat)
    }

    /// Preview/jump to the first match starting at/after `origin` (forward) or at/before `origin` (backward).
    /// When `strictly_after` is true (used for `n`/`N` and `*`/`#`), skips a match starting at `origin`.
    pub fn jump(
        &mut self,
        buffer: &TextBuffer,
        pattern: &str,
        origin: usize,
        direction: SearchDirection,
        strictly_after: bool,
    ) -> Option<SearchJump> {
        let matches = self.sync_matches(buffer, pattern);
        if matches.is_empty() {
            return None;
        }
        let total = matches.len();

        match direction {
            SearchDirection::Forward => {
                let idx = matches.iter().position(|r| {
                    if strictly_after {
                        r.start > origin
                    } else {
                        r.start >= origin
                    }
                });
                if let Some(i) = idx {
                    Some(SearchJump {
                        range: matches[i].clone(),
                        wrapped: false,
                        match_index: i,
                        total_matches: total,
                    })
                } else {
                    Some(SearchJump {
                        range: matches[0].clone(),
                        wrapped: true,
                        match_index: 0,
                        total_matches: total,
                    })
                }
            }
            SearchDirection::Backward => {
                let idx = matches.iter().rposition(|r| {
                    if strictly_after {
                        r.start < origin
                    } else {
                        r.start <= origin
                    }
                });
                if let Some(i) = idx {
                    Some(SearchJump {
                        range: matches[i].clone(),
                        wrapped: false,
                        match_index: i,
                        total_matches: total,
                    })
                } else {
                    let last = total - 1;
                    Some(SearchJump {
                        range: matches[last].clone(),
                        wrapped: true,
                        match_index: last,
                        total_matches: total,
                    })
                }
            }
        }
    }
}

/// Compile a Vim search/substitute pattern into a Rust `Regex`.
/// Uses smart-case (case-insensitive if all-lowercase) unless `force_case_insensitive` is set.
/// Falls back to a literal regex if the pattern is currently incomplete syntax (e.g. mid-typing `/[a`).
pub fn compile_search_regex(pattern: &str, force_case_insensitive: bool) -> Option<Regex> {
    if pattern.is_empty() {
        return None;
    }
    let case_insensitive = force_case_insensitive || !pattern.chars().any(|c| c.is_uppercase());
    RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .multi_line(true)
        .build()
        .or_else(|_| {
            RegexBuilder::new(&regex::escape(pattern))
                .case_insensitive(case_insensitive)
                .multi_line(true)
                .build()
        })
        .ok()
}

/// Compile a strict regex for `:s` (returning an error on invalid regex syntax).
pub fn compile_substitute_regex(pattern: &str, case_insensitive: bool) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .multi_line(true)
        .build()
        .map_err(|e| format!("Invalid pattern: {e}"))
}

/// Find all non-empty match byte ranges across `buffer`.
pub fn find_all_matches(
    buffer: &TextBuffer,
    pattern: &str,
    force_case_insensitive: bool,
) -> Vec<Range<usize>> {
    let Some(re) = compile_search_regex(pattern, force_case_insensitive) else {
        return Vec::new();
    };
    let text = buffer.text();
    re.find_iter(&text)
        .filter(|m| m.start() < m.end())
        .map(|m| m.start()..m.end())
        .collect()
}

/// Extract a `\b<word>\b` search pattern for the identifier under (or right of) `cursor_byte` (`*` / `#`).
pub fn word_under_cursor_pattern(buffer: &TextBuffer, cursor_byte: usize) -> Option<String> {
    if buffer.is_empty() {
        return None;
    }
    let line = buffer.byte_to_line(cursor_byte);
    let content = buffer.line_content_byte_range(line);
    if content.is_empty() {
        return None;
    }

    let rope = buffer.rope();
    let line_start = rope.byte_to_char(content.start);
    let line_end = rope.byte_to_char(content.end);
    let mut cur = rope
        .byte_to_char(cursor_byte)
        .min(line_end.saturating_sub(1));

    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if !is_word(rope.char(cur)) {
        // Vim searches forward on the current line for the next word char.
        while cur < line_end && !is_word(rope.char(cur)) {
            cur += 1;
        }
        if cur >= line_end {
            return None;
        }
    }

    let mut start = cur;
    while start > line_start && is_word(rope.char(start - 1)) {
        start -= 1;
    }
    let mut end = cur + 1;
    while end < line_end && is_word(rope.char(end)) {
        end += 1;
    }

    let word = buffer.slice_bytes(rope.char_to_byte(start)..rope.char_to_byte(end));
    if word.is_empty() {
        None
    } else {
        Some(format!(r"\b{}\b", regex::escape(&word)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubstituteFlags {
    pub global: bool,
    pub case_insensitive: bool,
    pub confirm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRangeSpec {
    CurrentLine,
    WholeFile,
    VisualSelection,
    Explicit {
        start_1based: usize,
        end_1based: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubstituteSpec {
    pub range: LineRangeSpec,
    pub pattern: String,
    pub replacement: String,
    pub flags: SubstituteFlags,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubstituteReport {
    pub replacements: usize,
    pub lines_changed: usize,
}

/// Resolve a [`LineRangeSpec`] into inclusive 0-based line indices `(start_line, end_line)`.
pub fn resolve_line_range(
    buffer: &TextBuffer,
    spec: LineRangeSpec,
    cursor_byte: usize,
    visual_lines: Option<(usize, usize)>,
) -> (usize, usize) {
    let last_line = buffer.len_lines().saturating_sub(1);
    match spec {
        LineRangeSpec::CurrentLine => {
            let l = buffer.byte_to_line(cursor_byte).min(last_line);
            (l, l)
        }
        LineRangeSpec::WholeFile => (0, last_line),
        LineRangeSpec::VisualSelection => {
            if let Some((a, b)) = visual_lines {
                (a.min(last_line), b.min(last_line))
            } else {
                let l = buffer.byte_to_line(cursor_byte).min(last_line);
                (l, l)
            }
        }
        LineRangeSpec::Explicit {
            start_1based,
            end_1based,
        } => {
            let s = start_1based.saturating_sub(1).min(last_line);
            let e = end_1based.saturating_sub(1).min(last_line);
            (s.min(e), s.max(e))
        }
    }
}

/// Collect target match byte ranges for a `:s` command over inclusive 0-based lines `start_line..=end_line`.
pub fn collect_substitute_matches(
    buffer: &TextBuffer,
    start_line: usize,
    end_line: usize,
    pattern: &str,
    flags: SubstituteFlags,
) -> Result<Vec<(Range<usize>, String)>, String> {
    let re = compile_substitute_regex(pattern, flags.case_insensitive)?;
    let mut results = Vec::new();

    for line_idx in start_line..=end_line.min(buffer.len_lines().saturating_sub(1)) {
        let content = buffer.line_content_byte_range(line_idx);
        let line_text = buffer.line_text(line_idx);
        for caps in re.captures_iter(&line_text) {
            if let Some(m) = caps.get(0) {
                let abs_start = content.start + m.start();
                let abs_end = content.start + m.end();
                results.push((abs_start..abs_end, m.as_str().to_string()));
                if !flags.global {
                    break;
                }
            }
        }
    }

    Ok(results)
}

/// Apply a non-confirming `:s` substitution immediately in a single undo group.
pub fn execute_substitute_immediate(
    buffer: &mut TextBuffer,
    start_line: usize,
    end_line: usize,
    pattern: &str,
    replacement: &str,
    flags: SubstituteFlags,
) -> Result<SubstituteReport, String> {
    let re = compile_substitute_regex(pattern, flags.case_insensitive)?;
    let mut replacements = 0usize;
    let mut lines_changed = 0usize;
    let mut last_changed_line = None;

    buffer.end_edit_group();
    buffer.begin_edit_group();

    // Process lines from bottom to top so edits on later lines never shift earlier line offsets.
    let clamped_end = end_line.min(buffer.len_lines().saturating_sub(1));
    for line_idx in (start_line..=clamped_end).rev() {
        let content = buffer.line_content_byte_range(line_idx);
        let line_text = buffer.line_text(line_idx);
        let mut count_on_line = 0usize;
        let new_line = if flags.global {
            re.replace_all(&line_text, |caps: &regex::Captures<'_>| {
                count_on_line += 1;
                expand_replacement(replacement, caps)
            })
            .into_owned()
        } else {
            re.replace(&line_text, |caps: &regex::Captures<'_>| {
                count_on_line += 1;
                expand_replacement(replacement, caps)
            })
            .into_owned()
        };

        if count_on_line > 0 {
            replacements += count_on_line;
            lines_changed += 1;
            last_changed_line = Some(line_idx);
            buffer.replace_range(content, &new_line);
        }
    }

    buffer.end_edit_group();

    if let Some(line_idx) = last_changed_line {
        let pos = crate::vim::motions::first_non_blank_on_line(buffer, line_idx);
        buffer.set_cursor(pos);
    }

    Ok(SubstituteReport {
        replacements,
        lines_changed,
    })
}

/// Interactive `:s/.../.../c` confirmation session state.
#[derive(Debug, Clone)]
pub struct ConfirmSubstituteState {
    pub replacement: String,
    /// Remaining candidate `(byte_range, expanded_replacement)` pairs.
    pub pending: Vec<(Range<usize>, String)>,
    pub index: usize,
    pub replaced_count: usize,
    pub lines_changed: HashSet<usize>,
    pub original_cursor: usize,
}

impl ConfirmSubstituteState {
    pub fn start(
        buffer: &TextBuffer,
        start_line: usize,
        end_line: usize,
        pattern: &str,
        replacement: &str,
        flags: SubstituteFlags,
    ) -> Result<Option<Self>, String> {
        let re = compile_substitute_regex(pattern, flags.case_insensitive)?;
        let mut pending = Vec::new();

        for line_idx in start_line..=end_line.min(buffer.len_lines().saturating_sub(1)) {
            let content = buffer.line_content_byte_range(line_idx);
            let line_text = buffer.line_text(line_idx);
            for caps in re.captures_iter(&line_text) {
                if let Some(m) = caps.get(0) {
                    let expanded = expand_replacement(replacement, &caps);
                    pending.push((
                        (content.start + m.start())..(content.start + m.end()),
                        expanded,
                    ));
                    if !flags.global {
                        break;
                    }
                }
            }
        }

        if pending.is_empty() {
            return Ok(None);
        }

        Ok(Some(Self {
            replacement: replacement.to_string(),
            pending,
            index: 0,
            replaced_count: 0,
            lines_changed: HashSet::new(),
            original_cursor: buffer.cursor(),
        }))
    }

    pub fn current_match(&self) -> Option<&Range<usize>> {
        self.pending.get(self.index).map(|(r, _)| r)
    }

    pub fn prompt_text(&self) -> String {
        format!(
            "replace with {} (y/n/a/q/l)? [{}/{}]",
            self.replacement,
            self.index + 1,
            self.pending.len()
        )
    }

    /// Replace the current match and shift all subsequent pending byte ranges.
    pub fn apply_current(&mut self, buffer: &mut TextBuffer) {
        let Some((range, expanded)) = self.pending.get(self.index).cloned() else {
            return;
        };
        let old_len = range.end - range.start;
        let new_len = expanded.len();
        let line = buffer.byte_to_line(range.start);
        buffer.replace_range(range.clone(), &expanded);
        self.replaced_count += 1;
        self.lines_changed.insert(line);

        let delta = new_len as isize - old_len as isize;
        if delta != 0 {
            for (r, _) in &mut self.pending[self.index + 1..] {
                r.start = (r.start as isize + delta).max(0) as usize;
                r.end = (r.end as isize + delta).max(0) as usize;
            }
        }
        self.index += 1;
    }

    pub fn skip_current(&mut self) {
        self.index += 1;
    }

    pub fn apply_all_remaining(&mut self, buffer: &mut TextBuffer) {
        while self.index < self.pending.len() {
            self.apply_current(buffer);
        }
    }

    pub fn is_done(&self) -> bool {
        self.index >= self.pending.len()
    }

    pub fn report(&self) -> SubstituteReport {
        SubstituteReport {
            replacements: self.replaced_count,
            lines_changed: self.lines_changed.len(),
        }
    }
}

/// Expand `&` (whole match) and `\1`..`\9` / `$1`..`$9` backreferences plus `\n`/`\t` escapes.
fn expand_replacement(template: &str, caps: &regex::Captures<'_>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('&') => out.push('&'),
                Some('\\') => out.push('\\'),
                Some(d @ '0'..='9') => {
                    let group = (d as usize) - ('0' as usize);
                    if let Some(m) = caps.get(group) {
                        out.push_str(m.as_str());
                    }
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            '&' => {
                if let Some(m) = caps.get(0) {
                    out.push_str(m.as_str());
                }
            }
            _ => out.push(ch),
        }
    }
    out
}
