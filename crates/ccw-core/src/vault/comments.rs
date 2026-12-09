//! Sidecar comments with live byte-offset tracking and fuzzy quote/context re-anchoring.
//!
//! Comments are stored strictly outside user `.md` files in
//! `<vault>/.ccwriter/comments/<doc-key>.toml` so Markdown files remain 100% pure plain text.

use crate::buffer::{ByteEdit, TextBuffer};
use crate::vault::{Vault, VaultError};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::PathBuf;

/// Number of surrounding Unicode scalar values (`char`s) stored in `prefix` and `suffix`.
pub const ANCHOR_CONTEXT_CHARS: usize = 48;

const SIDECAR_VERSION: u32 = 1;
const MIN_FUZZY_QUOTE_SIMILARITY: f64 = 0.55;
const MIN_FUZZY_COMBINED_SCORE: f64 = 0.58;

/// Quote + surrounding-context anchor stored in `<doc-key>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentAnchor {
    /// Exact quoted text originally highlighted.
    pub exact: String,
    /// Up to ~48 characters immediately preceding `exact`.
    pub prefix: String,
    /// Up to ~48 characters immediately following `exact`.
    pub suffix: String,
    /// Last known UTF-8 byte offset (used as a fast-path & tie-breaker).
    pub hint_offset: usize,
}

impl CommentAnchor {
    /// Build an anchor from `range` (UTF-8 byte offsets) inside `buffer`.
    pub fn from_buffer_range(buffer: &TextBuffer, range: Range<usize>) -> Self {
        let start = buffer.clamp_to_char_boundary(range.start);
        let end = buffer.clamp_to_char_boundary(range.end).max(start);
        let exact = buffer.slice_bytes(start..end);
        let (prefix, suffix) = extract_context_from_buffer(buffer, start, end);
        Self {
            exact,
            prefix,
            suffix,
            hint_offset: start,
        }
    }

    /// Build an anchor from `range` inside a plain `&str`.
    pub fn from_text_range(text: &str, range: Range<usize>) -> Self {
        let start = floor_char_boundary(text, range.start);
        let end = floor_char_boundary(text, range.end).max(start);
        let exact = text[start..end].to_string();
        let (prefix, suffix) = extract_context_from_str(text, start, end);
        Self {
            exact,
            prefix,
            suffix,
            hint_offset: start,
        }
    }
}

/// Persistent comment record serialized into `<vault>/.ccwriter/comments/<doc-key>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentRecord {
    pub id: String,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub resolved: bool,
    pub anchor: CommentAnchor,
}

/// Top-level TOML sidecar file schema for a single document's comments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommentSidecar {
    pub version: u32,
    pub comments: Vec<CommentRecord>,
}

impl Default for CommentSidecar {
    fn default() -> Self {
        Self {
            version: SIDECAR_VERSION,
            comments: Vec::new(),
        }
    }
}

/// Runtime comment paired with its live resolved byte range and 0-based line index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveComment {
    pub record: CommentRecord,
    /// `Some(start..end)` when anchored in the current document; `None` when Unanchored.
    pub resolved_range: Option<Range<usize>>,
    /// 0-based line index of `resolved_range.start`, when anchored.
    pub line: Option<usize>,
}

impl LiveComment {
    pub fn is_anchored(&self) -> bool {
        self.resolved_range.is_some()
    }
}

/// In-memory manager keeping a document's comments synchronized with live buffer edits.
#[derive(Debug, Clone, Default)]
pub struct DocumentComments {
    items: Vec<LiveComment>,
    synced_doc_id: u64,
    synced_revision: u64,
}

impl DocumentComments {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolve all comments from a persisted sidecar against `buffer` using fuzzy re-anchoring.
    pub fn from_sidecar(sidecar: CommentSidecar, buffer: &TextBuffer) -> Self {
        let text = buffer.text();
        let items = sidecar
            .comments
            .into_iter()
            .map(|mut record| {
                let resolved_range = reanchor_in_text(&text, &record.anchor);
                let line = resolved_range.as_ref().map(|r| {
                    record.anchor.hint_offset = r.start;
                    buffer.byte_to_line(r.start)
                });
                LiveComment {
                    record,
                    resolved_range,
                    line,
                }
            })
            .collect();

        Self {
            items,
            synced_doc_id: buffer.doc_id(),
            synced_revision: buffer.revision(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn items(&self) -> &[LiveComment] {
        &self.items
    }

    pub fn get(&self, id: &str) -> Option<&LiveComment> {
        self.items.iter().find(|c| c.record.id == id)
    }

    /// Count of unresolved comments (both anchored and unanchored).
    pub fn open_count(&self) -> usize {
        self.items.iter().filter(|c| !c.record.resolved).count()
    }

    /// Count of resolved comments.
    pub fn resolved_count(&self) -> usize {
        self.items.iter().filter(|c| c.record.resolved).count()
    }

    /// Count of unanchored comments (filtered by `include_resolved`).
    pub fn unanchored_count(&self, include_resolved: bool) -> usize {
        self.items
            .iter()
            .filter(|c| !c.is_anchored() && (include_resolved || !c.record.resolved))
            .count()
    }

    /// Anchored comments sorted in document reading order.
    pub fn anchored_comments(&self, include_resolved: bool) -> Vec<&LiveComment> {
        let mut out: Vec<&LiveComment> = self
            .items
            .iter()
            .filter(|c| c.is_anchored() && (include_resolved || !c.record.resolved))
            .collect();
        out.sort_by_key(|c| {
            let r = c
                .resolved_range
                .as_ref()
                .map_or((0, 0), |r| (r.start, r.end));
            (r.0, r.1, c.record.created_at.as_str())
        });
        out
    }

    /// Unanchored comments sorted by creation timestamp.
    pub fn unanchored_comments(&self, include_resolved: bool) -> Vec<&LiveComment> {
        let mut out: Vec<&LiveComment> = self
            .items
            .iter()
            .filter(|c| !c.is_anchored() && (include_resolved || !c.record.resolved))
            .collect();
        out.sort_by(|a, b| a.record.created_at.cmp(&b.record.created_at));
        out
    }

    /// Find the narrowest anchored comment containing `byte_offset` (preferring unresolved comments).
    pub fn comment_at_offset(
        &self,
        byte_offset: usize,
        include_resolved: bool,
    ) -> Option<&LiveComment> {
        self.items
            .iter()
            .filter(|c| include_resolved || !c.record.resolved)
            .filter_map(|c| {
                let r = c.resolved_range.as_ref()?;
                if byte_offset >= r.start && byte_offset < r.end {
                    let span_len = r.end - r.start;
                    let resolved_rank = usize::from(c.record.resolved);
                    Some(((resolved_rank, span_len), c))
                } else {
                    None
                }
            })
            .min_by_key(|(key, _)| *key)
            .map(|(_, c)| c)
    }

    /// Add a new comment anchored to `range` in `buffer`. Returns the new comment's ID.
    pub fn add_comment(
        &mut self,
        buffer: &TextBuffer,
        range: Range<usize>,
        body: String,
    ) -> Option<String> {
        let body = body.trim().to_string();
        if body.is_empty() {
            return None;
        }
        let start = buffer.clamp_to_char_boundary(range.start);
        let end = buffer.clamp_to_char_boundary(range.end).max(start);
        if start >= end {
            return None;
        }
        let anchor = CommentAnchor::from_buffer_range(buffer, start..end);
        let now = Utc::now().to_rfc3339();
        let id = uuid::Uuid::new_v4().to_string();
        let line = buffer.byte_to_line(start);
        self.items.push(LiveComment {
            record: CommentRecord {
                id: id.clone(),
                body,
                created_at: now.clone(),
                updated_at: now,
                resolved: false,
                anchor,
            },
            resolved_range: Some(start..end),
            line: Some(line),
        });
        self.synced_doc_id = buffer.doc_id();
        self.synced_revision = buffer.revision();
        Some(id)
    }

    /// Update the body text of an existing comment.
    pub fn update_body(&mut self, id: &str, new_body: String) -> bool {
        let trimmed = new_body.trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(item) = self.items.iter_mut().find(|c| c.record.id == id) {
            item.record.body = trimmed;
            item.record.updated_at = Utc::now().to_rfc3339();
            true
        } else {
            false
        }
    }

    /// Toggle a comment's resolved flag, returning the new `resolved` state.
    pub fn toggle_resolved(&mut self, id: &str) -> Option<bool> {
        let item = self.items.iter_mut().find(|c| c.record.id == id)?;
        item.record.resolved = !item.record.resolved;
        item.record.updated_at = Utc::now().to_rfc3339();
        Some(item.record.resolved)
    }

    /// Delete a comment by ID. Returns `true` if a comment was removed.
    pub fn delete_comment(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|c| c.record.id != id);
        self.items.len() != before
    }

    /// Synchronize all live comment ranges with `buffer`.
    ///
    /// Uses O(1) incremental byte-edit tracking during normal typing/editing and falls
    /// back to fuzzy quote/context re-anchoring after full disk reloads or large edit gaps.
    /// Returns `true` if any comment range or anchored state changed.
    pub fn sync_with_buffer(&mut self, buffer: &TextBuffer) -> bool {
        if self.items.is_empty() {
            self.synced_doc_id = buffer.doc_id();
            self.synced_revision = buffer.revision();
            return false;
        }
        if self.synced_doc_id == buffer.doc_id() && self.synced_revision == buffer.revision() {
            return false;
        }

        let changed = if self.synced_doc_id == buffer.doc_id()
            && let Some(edits) = buffer.byte_edits_since(self.synced_revision)
        {
            if edits.is_empty() {
                false
            } else {
                let mut any_changed = false;
                let mut had_insertion = false;
                for edit in edits {
                    if edit.inserted_len > 0 {
                        had_insertion = true;
                    }
                    if self.apply_byte_edit(edit) {
                        any_changed = true;
                    }
                }
                // Refresh line indices & exact/context snapshots for surviving ranges,
                // and try recovering any unanchored comment after insertions (e.g. undo).
                let mut lazy_text: Option<String> = None;
                for item in &mut self.items {
                    if let Some(range) = item.resolved_range.clone() {
                        let start = buffer.clamp_to_char_boundary(range.start);
                        let end = buffer.clamp_to_char_boundary(range.end).max(start);
                        if start < end {
                            item.resolved_range = Some(start..end);
                            item.line = Some(buffer.byte_to_line(start));
                            item.record.anchor.hint_offset = start;
                            item.record.anchor.exact = buffer.slice_bytes(start..end);
                        } else {
                            item.resolved_range = None;
                            item.line = None;
                            any_changed = true;
                        }
                    } else if had_insertion {
                        let text = lazy_text.get_or_insert_with(|| buffer.text());
                        if let Some(found) = reanchor_in_text(text, &item.record.anchor) {
                            item.record.anchor.hint_offset = found.start;
                            item.line = Some(buffer.byte_to_line(found.start));
                            item.resolved_range = Some(found);
                            any_changed = true;
                        }
                    }
                }
                any_changed
            }
        } else {
            self.reanchor_all(buffer)
        };

        self.synced_doc_id = buffer.doc_id();
        self.synced_revision = buffer.revision();
        changed
    }

    /// Run full fuzzy re-anchoring across every comment against `buffer`.
    pub fn reanchor_all(&mut self, buffer: &TextBuffer) -> bool {
        let text = buffer.text();
        let mut changed = false;
        for item in &mut self.items {
            let next = reanchor_in_text(&text, &item.record.anchor);
            if next != item.resolved_range {
                changed = true;
            }
            if let Some(r) = &next {
                item.record.anchor.hint_offset = r.start;
                item.line = Some(buffer.byte_to_line(r.start));
            } else {
                item.line = None;
            }
            item.resolved_range = next;
        }
        self.synced_doc_id = buffer.doc_id();
        self.synced_revision = buffer.revision();
        changed
    }

    /// Build a fresh [`CommentSidecar`] for persistence, refreshing `prefix`/`suffix`/`hint_offset`
    /// for all anchored comments so context stays up to date across sessions.
    pub fn to_sidecar(&self, buffer: &TextBuffer) -> CommentSidecar {
        let comments = self
            .items
            .iter()
            .map(|item| {
                let mut record = item.record.clone();
                if let Some(range) = &item.resolved_range
                    && range.start < range.end
                    && range.end <= buffer.len_bytes()
                {
                    record.anchor = CommentAnchor::from_buffer_range(buffer, range.clone());
                }
                record
            })
            .collect();
        CommentSidecar {
            version: SIDECAR_VERSION,
            comments,
        }
    }

    fn apply_byte_edit(&mut self, edit: ByteEdit) -> bool {
        let edit_start = edit.byte_offset;
        let edit_end = edit.byte_offset + edit.deleted_len;
        let delta = edit.inserted_len as isize - edit.deleted_len as isize;
        let mut changed = false;

        for item in &mut self.items {
            let Some(range) = item.resolved_range.clone() else {
                continue;
            };
            let next = adjust_range_for_edit(range.clone(), edit_start, edit_end, delta);
            if next != Some(range) {
                changed = true;
            }
            item.resolved_range = next;
        }
        changed
    }
}

/// Adjust a live byte range for a single replacement `edit_start..edit_end` with net byte `delta`.
fn adjust_range_for_edit(
    range: Range<usize>,
    edit_start: usize,
    edit_end: usize,
    delta: isize,
) -> Option<Range<usize>> {
    // 1. Edit strictly before range (including insertion right at `range.start`):
    //    shift entire range by `delta`.
    if edit_end <= range.start {
        let new_start = (range.start as isize + delta).max(0) as usize;
        let new_end = (range.end as isize + delta).max(new_start as isize) as usize;
        return (new_start < new_end).then_some(new_start..new_end);
    }

    // 2. Edit strictly after range (including insertion right at `range.end`):
    //    range untouched.
    if edit_start >= range.end {
        return Some(range);
    }

    // 3. Edit completely encloses the range -> passage was removed/overwritten: unanchor.
    if edit_start <= range.start && edit_end >= range.end {
        return None;
    }

    // 4. Edit strictly inside the range -> grow or shrink end by `delta`.
    if edit_start >= range.start && edit_end <= range.end {
        let new_end = (range.end as isize + delta).max(range.start as isize) as usize;
        return (range.start < new_end).then_some(range.start..new_end);
    }

    // 5. Partial overlap on the left edge (`edit_start < range.start < edit_end < range.end`).
    if edit_start < range.start && edit_end < range.end {
        let new_start = (edit_end as isize + delta).max(0) as usize;
        let new_end = (range.end as isize + delta).max(new_start as isize) as usize;
        return (new_start < new_end).then_some(new_start..new_end);
    }

    // 6. Partial overlap on the right edge (`range.start < edit_start < range.end < edit_end`).
    let new_end = edit_start;
    (range.start < new_end).then_some(range.start..new_end)
}

/// Return the default anchor range for creating a comment when no visual selection is active:
/// trims leading/trailing whitespace on the cursor's current line; falls back to the full line
/// or non-empty document range.
pub fn default_line_anchor_range(buffer: &TextBuffer, cursor_byte: usize) -> Option<Range<usize>> {
    if buffer.is_empty() {
        return None;
    }
    let line_idx = buffer.byte_to_line(cursor_byte);
    let line_range = buffer.line_content_byte_range(line_idx);
    if line_range.is_empty() {
        return None;
    }
    let text = buffer.slice_bytes(line_range.clone());
    let trimmed_start = text.len() - text.trim_start().len();
    let trimmed_end = text.trim_end().len();
    if trimmed_start < trimmed_end {
        Some((line_range.start + trimmed_start)..(line_range.start + trimmed_end))
    } else {
        Some(line_range)
    }
}

/// Sidecar path `<vault>/.ccwriter/comments/<doc-key>.toml`.
pub fn comment_sidecar_path(vault: &Vault, doc_key: &str) -> PathBuf {
    vault.comments_dir().join(format!("{doc_key}.toml"))
}

/// Load `<vault>/.ccwriter/comments/<doc-key>.toml`, returning an empty sidecar if absent.
pub fn load_comments_sidecar(vault: &Vault, doc_key: &str) -> Result<CommentSidecar, VaultError> {
    let path = comment_sidecar_path(vault, doc_key);
    if !path.exists() {
        return Ok(CommentSidecar::default());
    }
    let raw = fs::read_to_string(path)?;
    Ok(toml::from_str(&raw)?)
}

/// Persist `<vault>/.ccwriter/comments/<doc-key>.toml` atomically.
/// Removes the sidecar file if `sidecar.comments` is empty so `.ccwriter/comments/` stays tidy.
pub fn save_comments_sidecar(
    vault: &Vault,
    doc_key: &str,
    sidecar: &CommentSidecar,
) -> Result<(), VaultError> {
    let path = comment_sidecar_path(vault, doc_key);
    if sidecar.comments.is_empty() {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        return Ok(());
    }
    let dir = vault.comments_dir();
    fs::create_dir_all(&dir)?;
    let content = toml::to_string_pretty(sidecar)?;
    let tmp_path = dir.join(format!(".{doc_key}.{}.tmp", uuid::Uuid::new_v4()));
    match fs::write(&tmp_path, &content).and_then(|()| fs::rename(&tmp_path, &path)) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(&tmp_path);
            fs::write(&path, content)?;
            Ok(())
        }
    }
}

/// Fuzzy quote + surrounding-context re-anchoring algorithm.
///
/// Resolves `anchor` inside `text` through three progressive tiers:
/// 1. Exact substring match scored by `prefix` + `suffix` context and `hint_offset` proximity.
/// 2. Whitespace-normalized match (handles external line-wrapping/reflowing).
/// 3. Fuzzy landmark + salient-token match (handles light edits inside the quoted passage).
///
/// Returns `None` when the passage was deleted or altered beyond recognition so the caller
/// can gracefully surface the comment under **Unanchored**.
pub fn reanchor_in_text(text: &str, anchor: &CommentAnchor) -> Option<Range<usize>> {
    if text.is_empty() || anchor.exact.is_empty() {
        return None;
    }

    // Tier 0: Fast path — exact match directly at `hint_offset`.
    let hint = floor_char_boundary(text, anchor.hint_offset);
    if text[hint..].starts_with(&anchor.exact) {
        let end = hint + anchor.exact.len();
        let ctx_score = context_similarity(text, hint, end, &anchor.prefix, &anchor.suffix);
        // If context matches strongly (or no context was recorded), accept immediately in O(|exact|).
        if ctx_score >= 0.75 || (anchor.prefix.is_empty() && anchor.suffix.is_empty()) {
            return Some(hint..end);
        }
    }

    // Tier 1: All exact substring occurrences, scored by prefix + suffix + hint distance.
    let mut best_exact: Option<(f64, Range<usize>)> = None;
    for (pos, _) in text.match_indices(&anchor.exact) {
        let end = pos + anchor.exact.len();
        let ctx = context_similarity(text, pos, end, &anchor.prefix, &anchor.suffix);
        let prox = hint_proximity(pos, anchor.hint_offset, text.len());
        let score = ctx * 0.88 + prox * 0.12;
        if best_exact.as_ref().is_none_or(|(best, _)| score > *best) {
            best_exact = Some((score, pos..end));
        }
    }
    if let Some((_, range)) = best_exact {
        return Some(range);
    }

    // Tier 2: Whitespace-normalized exact match (handles external prose re-wrapping).
    if let Some(range) = match_normalized_whitespace(text, anchor) {
        return Some(range);
    }

    // Tier 3: Fuzzy context-landmark & salient-token match for lightly edited passages.
    match_fuzzy_passage(text, anchor)
}

fn match_normalized_whitespace(text: &str, anchor: &CommentAnchor) -> Option<Range<usize>> {
    let norm_needle = normalize_whitespace_str(&anchor.exact);
    if norm_needle.is_empty() {
        return None;
    }

    // Build normalized text + byte-offset map back into `text`.
    let mut norm_hay = String::with_capacity(text.len());
    let mut byte_map: Vec<usize> = Vec::with_capacity(text.len());
    let mut in_ws = false;

    for (byte_idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if !in_ws {
                norm_hay.push(' ');
                byte_map.push(byte_idx);
                in_ws = true;
            }
        } else {
            in_ws = false;
            let mut buf = [0u8; 4];
            let encoded = ch.encode_utf8(&mut buf);
            norm_hay.push_str(encoded);
            for _ in 0..encoded.len() {
                byte_map.push(byte_idx);
            }
        }
    }

    let mut best: Option<(f64, Range<usize>)> = None;
    for (norm_pos, _) in norm_hay.match_indices(&norm_needle) {
        let norm_end = norm_pos + norm_needle.len();
        let orig_start = *byte_map.get(norm_pos)?;
        let orig_end = if norm_end < byte_map.len() {
            // Find the end of the last matched char before the next normalized char.
            let last_char_start = byte_map[norm_end - 1];
            text[last_char_start..]
                .chars()
                .next()
                .map_or(text.len(), |c| last_char_start + c.len_utf8())
        } else {
            text.len()
        };
        if orig_start >= orig_end || orig_end > text.len() {
            continue;
        }
        let ctx = context_similarity(text, orig_start, orig_end, &anchor.prefix, &anchor.suffix);
        let prox = hint_proximity(orig_start, anchor.hint_offset, text.len());
        let score = ctx * 0.88 + prox * 0.12;
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, orig_start..orig_end));
        }
    }
    best.map(|(_, r)| r)
}

fn match_fuzzy_passage(text: &str, anchor: &CommentAnchor) -> Option<Range<usize>> {
    let target_len = anchor.exact.len();
    let min_span = (target_len / 3).max(1);
    let max_span = (target_len * 2 + 64).min(text.len());

    let mut candidates: Vec<Range<usize>> = Vec::new();

    // 3a. Context landmark pairing: find suffix-of-prefix and prefix-of-suffix in `text`.
    let prefix_probe = tail_chars(&anchor.prefix, 20);
    let suffix_probe = head_chars(&anchor.suffix, 20);

    let prefix_hits: Vec<usize> = if prefix_probe.chars().count() >= 5 {
        text.match_indices(prefix_probe)
            .take(24)
            .map(|(i, _)| i + prefix_probe.len())
            .collect()
    } else {
        Vec::new()
    };

    let suffix_hits: Vec<usize> = if suffix_probe.chars().count() >= 5 {
        text.match_indices(suffix_probe)
            .take(24)
            .map(|(i, _)| i)
            .collect()
    } else {
        Vec::new()
    };

    // Pair nearby prefix & suffix hits directly.
    for &p_end in &prefix_hits {
        for &s_start in &suffix_hits {
            if s_start > p_end {
                let span = s_start - p_end;
                if span >= min_span && span <= max_span {
                    candidates.push(p_end..s_start);
                }
            }
        }
        // Single-sided window after prefix landmark.
        let approx_end = snap_end_to_word(text, (p_end + target_len).min(text.len()));
        if approx_end > p_end {
            candidates.push(p_end..approx_end);
        }
    }

    for &s_start in &suffix_hits {
        // Single-sided window before suffix landmark.
        let approx_start = snap_start_to_word(text, s_start.saturating_sub(target_len));
        if s_start > approx_start {
            candidates.push(approx_start..s_start);
        }
    }

    // 3b. Salient token anchors from `anchor.exact` (handles cases where BOTH surrounding
    //     context and part of the quote changed).
    let salient = extract_salient_tokens(&anchor.exact);
    for (token_offset, token) in salient {
        for (hit_pos, _) in text.match_indices(token).take(16) {
            let est_start = snap_start_to_word(text, hit_pos.saturating_sub(token_offset));
            let est_end = snap_end_to_word(text, (est_start + target_len).min(text.len()));
            if est_end > est_start {
                candidates.push(est_start..est_end);
            }
        }
    }

    // 3c. Window right around `hint_offset` as a final candidate.
    if !text.is_empty() {
        let hint_start = snap_start_to_word(text, floor_char_boundary(text, anchor.hint_offset));
        let hint_end = snap_end_to_word(text, (hint_start + target_len).min(text.len()));
        if hint_end > hint_start {
            candidates.push(hint_start..hint_end);
        }
    }

    // Deduplicate and score candidates.
    candidates.sort_by_key(|r| (r.start, r.end));
    candidates.dedup();

    let mut best: Option<(f64, Range<usize>)> = None;
    for range in candidates {
        let start = floor_char_boundary(text, range.start);
        let end = ceil_char_boundary(text, range.end);
        if start >= end || end > text.len() {
            continue;
        }
        let slice = &text[start..end];
        let quote_sim = text_similarity(&anchor.exact, slice);
        if quote_sim < MIN_FUZZY_QUOTE_SIMILARITY {
            continue;
        }
        let ctx_sim = context_similarity(text, start, end, &anchor.prefix, &anchor.suffix);
        let prox = hint_proximity(start, anchor.hint_offset, text.len());
        let has_context = !anchor.prefix.is_empty() || !anchor.suffix.is_empty();
        let combined = if has_context {
            quote_sim * 0.65 + ctx_sim * 0.30 + prox * 0.05
        } else {
            quote_sim * 0.92 + prox * 0.08
        };
        if combined >= MIN_FUZZY_COMBINED_SCORE && best.as_ref().is_none_or(|(b, _)| combined > *b)
        {
            best = Some((combined, start..end));
        }
    }

    best.map(|(_, range)| trim_range_whitespace(text, range))
}

fn trim_range_whitespace(text: &str, range: Range<usize>) -> Range<usize> {
    let slice = &text[range.start..range.end];
    let lead = slice.len() - slice.trim_start().len();
    let trail = slice.trim_end().len();
    if lead < trail {
        (range.start + lead)..(range.start + trail)
    } else {
        range
    }
}

fn extract_context_from_buffer(buffer: &TextBuffer, start: usize, end: usize) -> (String, String) {
    let rope = buffer.rope();
    let start_char = rope.byte_to_char(start);
    let end_char = rope.byte_to_char(end);
    let pre_start_char = start_char.saturating_sub(ANCHOR_CONTEXT_CHARS);
    let suf_end_char = (end_char + ANCHOR_CONTEXT_CHARS).min(rope.len_chars());
    let prefix = rope.slice(pre_start_char..start_char).to_string();
    let suffix = rope.slice(end_char..suf_end_char).to_string();
    (prefix, suffix)
}

fn extract_context_from_str(text: &str, start: usize, end: usize) -> (String, String) {
    let prefix = tail_chars(&text[..start], ANCHOR_CONTEXT_CHARS).to_string();
    let suffix = head_chars(&text[end..], ANCHOR_CONTEXT_CHARS).to_string();
    (prefix, suffix)
}

fn head_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn tail_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    match s.char_indices().rev().nth(max_chars - 1) {
        Some((idx, _)) => &s[idx..],
        None => s,
    }
}

fn context_similarity(text: &str, start: usize, end: usize, prefix: &str, suffix: &str) -> f64 {
    let mut weight_sum = 0.0f64;
    let mut score_sum = 0.0f64;

    if !prefix.is_empty() {
        let actual_prefix = tail_chars(&text[..start], ANCHOR_CONTEXT_CHARS);
        score_sum += suffix_overlap_similarity(prefix, actual_prefix);
        weight_sum += 1.0;
    }
    if !suffix.is_empty() {
        let actual_suffix = head_chars(&text[end..], ANCHOR_CONTEXT_CHARS);
        score_sum += prefix_overlap_similarity(suffix, actual_suffix);
        weight_sum += 1.0;
    }

    if weight_sum == 0.0 {
        0.5
    } else {
        score_sum / weight_sum
    }
}

/// Similarity between two prefix strings, emphasizing characters closest to the anchor boundary.
fn suffix_overlap_similarity(expected: &str, actual: &str) -> f64 {
    if expected.is_empty() && actual.is_empty() {
        return 1.0;
    }
    if expected.is_empty() || actual.is_empty() {
        return 0.0;
    }
    let exp_rev: Vec<char> = expected.chars().rev().collect();
    let act_rev: Vec<char> = actual.chars().rev().collect();
    let common = exp_rev
        .iter()
        .zip(act_rev.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let denom = exp_rev.len().max(1) as f64;
    let boundary_score = (common as f64 / denom).min(1.0);
    let dice = bigram_dice_similarity(expected, actual);
    boundary_score.max(dice * 0.9)
}

/// Similarity between two suffix strings, emphasizing characters closest to the anchor boundary.
fn prefix_overlap_similarity(expected: &str, actual: &str) -> f64 {
    if expected.is_empty() && actual.is_empty() {
        return 1.0;
    }
    if expected.is_empty() || actual.is_empty() {
        return 0.0;
    }
    let common = expected
        .chars()
        .zip(actual.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let denom = expected.chars().count().max(1) as f64;
    let boundary_score = (common as f64 / denom).min(1.0);
    let dice = bigram_dice_similarity(expected, actual);
    boundary_score.max(dice * 0.9)
}

fn hint_proximity(pos: usize, hint_offset: usize, total_len: usize) -> f64 {
    if total_len == 0 {
        return 1.0;
    }
    let dist = pos.abs_diff(hint_offset) as f64;
    1.0 - (dist / (total_len as f64)).min(1.0)
}

fn normalize_whitespace_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            out.push(ch);
        }
    }
    out
}

/// Combined character bigram Dice similarity and token overlap (0.0..=1.0).
fn text_similarity(a: &str, b: &str) -> f64 {
    let norm_a = normalize_whitespace_str(a.trim());
    let norm_b = normalize_whitespace_str(b.trim());
    if norm_a.is_empty() || norm_b.is_empty() {
        return 0.0;
    }
    if norm_a == norm_b {
        return 1.0;
    }
    let dice = bigram_dice_similarity(&norm_a, &norm_b);
    let words_a: Vec<String> = norm_a
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let words_b: Vec<String> = norm_b
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();

    if words_a.is_empty() || words_b.is_empty() {
        return dice;
    }

    let mut counts_a: HashMap<&str, usize> = HashMap::new();
    for w in &words_a {
        *counts_a.entry(w.as_str()).or_insert(0) += 1;
    }
    let mut overlap = 0usize;
    for w in &words_b {
        if let Some(cnt) = counts_a.get_mut(w.as_str())
            && *cnt > 0
        {
            *cnt -= 1;
            overlap += 1;
        }
    }
    let word_dice = (2.0 * overlap as f64) / ((words_a.len() + words_b.len()) as f64);
    dice * 0.6 + word_dice * 0.4
}

fn bigram_dice_similarity(a: &str, b: &str) -> f64 {
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    if ca.len() < 2 || cb.len() < 2 {
        return if ca == cb { 1.0 } else { 0.0 };
    }
    let mut map: HashMap<(char, char), usize> = HashMap::with_capacity(ca.len());
    for pair in ca.windows(2) {
        *map.entry((pair[0], pair[1])).or_insert(0) += 1;
    }
    let mut matches = 0usize;
    for pair in cb.windows(2) {
        if let Some(cnt) = map.get_mut(&(pair[0], pair[1]))
            && *cnt > 0
        {
            *cnt -= 1;
            matches += 1;
        }
    }
    (2.0 * matches as f64) / ((ca.len() - 1 + cb.len() - 1) as f64)
}

/// Extract up to 3 longest alphanumeric words (>= 4 chars) with their byte offsets inside `exact`.
fn extract_salient_tokens(exact: &str) -> Vec<(usize, &str)> {
    let mut tokens: Vec<(usize, &str)> = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in exact.char_indices() {
        if ch.is_alphanumeric() {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            let tok = &exact[s..idx];
            if tok.chars().count() >= 4 {
                tokens.push((s, tok));
            }
        }
    }
    if let Some(s) = start {
        let tok = &exact[s..];
        if tok.chars().count() >= 4 {
            tokens.push((s, tok));
        }
    }
    // Prefer longer, more distinctive tokens.
    tokens.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
    tokens.truncate(3);
    tokens
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn snap_start_to_word(text: &str, offset: usize) -> usize {
    let mut i = floor_char_boundary(text, offset);
    // If we landed mid-word, step left to the start of the word (bounded to 24 bytes).
    let mut walked = 0usize;
    while i > 0 && walked < 24 {
        let prev = floor_char_boundary(text, i - 1);
        let Some(ch) = text[prev..i].chars().next() else {
            break;
        };
        if ch.is_alphanumeric() {
            walked += i - prev;
            i = prev;
        } else {
            break;
        }
    }
    i
}

fn snap_end_to_word(text: &str, offset: usize) -> usize {
    let mut i = ceil_char_boundary(text, offset);
    let mut walked = 0usize;
    while i < text.len() && walked < 24 {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        if ch.is_alphanumeric() {
            let len = ch.len_utf8();
            walked += len;
            i += len;
        } else {
            break;
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_vault() -> (Vault, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ccw_comments_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        (Vault::new(&dir), dir)
    }

    #[test]
    fn sidecar_toml_round_trip_and_clean_deletion() {
        let (vault, dir) = temp_vault();
        let doc_key = vault.get_or_create_doc_key("essay.md").unwrap();
        let buf = TextBuffer::from_str("Hello focused world.\nSecond line here.");

        let mut mgr = DocumentComments::new();
        let start = buf.text().find("focused").unwrap();
        let id = mgr
            .add_comment(
                &buf,
                start..start + "focused".len(),
                "Tighten adjective?".into(),
            )
            .unwrap();

        let sidecar = mgr.to_sidecar(&buf);
        save_comments_sidecar(&vault, &doc_key, &sidecar).unwrap();
        assert!(comment_sidecar_path(&vault, &doc_key).exists());

        let reloaded_sidecar = load_comments_sidecar(&vault, &doc_key).unwrap();
        assert_eq!(reloaded_sidecar.comments.len(), 1);
        assert_eq!(reloaded_sidecar.comments[0].id, id);
        assert_eq!(reloaded_sidecar.comments[0].anchor.exact, "focused");

        let reloaded_mgr = DocumentComments::from_sidecar(reloaded_sidecar, &buf);
        assert_eq!(
            reloaded_mgr.get(&id).unwrap().resolved_range,
            Some(start..start + "focused".len())
        );

        // Deleting all comments removes the sidecar file cleanly.
        assert!(mgr.delete_comment(&id));
        save_comments_sidecar(&vault, &doc_key, &mgr.to_sidecar(&buf)).unwrap();
        assert!(!comment_sidecar_path(&vault, &doc_key).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_offset_tracking_handles_insertions_deletions_inside_edits_and_undo() {
        let mut buf = TextBuffer::from_str("Alpha beta gamma delta epsilon.");
        let mut mgr = DocumentComments::new();
        let start = buf.text().find("gamma").unwrap();
        let id = mgr
            .add_comment(&buf, start..start + "gamma".len(), "Check word".into())
            .unwrap();

        // Insert before the anchored span -> shifts forward.
        buf.replace_range(0..0, "Prefix: ");
        assert!(mgr.sync_with_buffer(&buf));
        let expected_start = buf.text().find("gamma").unwrap();
        assert_eq!(
            mgr.get(&id).unwrap().resolved_range,
            Some(expected_start..expected_start + "gamma".len())
        );

        // Edit inside the anchored span -> expands cleanly.
        let inner_pos = expected_start + 3;
        buf.replace_range(inner_pos..inner_pos, "ZZ");
        mgr.sync_with_buffer(&buf);
        let r = mgr.get(&id).unwrap().resolved_range.clone().unwrap();
        assert_eq!(buf.slice_bytes(r), "gamZZma");

        // Delete the entire passage -> becomes Unanchored.
        let r = mgr.get(&id).unwrap().resolved_range.clone().unwrap();
        buf.replace_range(r.start - 1..r.end + 1, " ");
        mgr.sync_with_buffer(&buf);
        assert_eq!(mgr.get(&id).unwrap().resolved_range, None);

        // Undo restores the text -> live sync recovers the anchor automatically!
        assert!(buf.undo());
        mgr.sync_with_buffer(&buf);
        let recovered = mgr.get(&id).unwrap().resolved_range.clone().unwrap();
        assert_eq!(buf.slice_bytes(recovered), "gamZZma");
    }

    #[test]
    fn fuzzy_reanchor_disambiguates_duplicate_phrases_via_context() {
        let orig =
            "Chapter 1: the quiet river runs north.\n\nChapter 2: the quiet river runs south.\n";
        let second_pos = orig.rfind("the quiet river").unwrap();
        let anchor =
            CommentAnchor::from_text_range(orig, second_pos..second_pos + "the quiet river".len());

        // External edit inserts a whole paragraph at the top, shifting offsets dramatically.
        let modified = format!("Prologue: A long introductory passage added externally.\n\n{orig}");
        let resolved = reanchor_in_text(&modified, &anchor).unwrap();
        assert_eq!(&modified[resolved.clone()], "the quiet river");
        assert!(modified[resolved.end..].starts_with(" runs south."));
    }

    #[test]
    fn fuzzy_reanchor_handles_external_rewrap_and_minor_edits_and_full_removal() {
        let orig = "Before context here. The focused writer removes visual noise cleanly. After context here.";
        let target = "The focused writer removes visual noise cleanly.";
        let start = orig.find(target).unwrap();
        let anchor = CommentAnchor::from_text_range(orig, start..start + target.len());

        // 1. Whitespace re-wrap externally.
        let rewrapped = "Before context here. The focused writer\nremoves   visual noise cleanly. After context here.";
        let r1 = reanchor_in_text(rewrapped, &anchor).unwrap();
        assert!(rewrapped[r1].contains("focused writer"));

        // 2. Minor word edit inside the commented passage externally.
        let minor_edit = "Before context here. The focused author removes visual noise cleanly. After context here.";
        let r2 = reanchor_in_text(minor_edit, &anchor).unwrap();
        assert_eq!(
            &minor_edit[r2],
            "The focused author removes visual noise cleanly."
        );

        // 3. Passage completely removed externally -> Unanchored (`None`).
        let deleted = "Before context here. Completely unrelated discussion about astronomy. After context here.";
        assert_eq!(reanchor_in_text(deleted, &anchor), None);
    }

    #[test]
    fn utf8_emoji_and_multibyte_anchors_never_panic() {
        let text = "Café résumé — ✨ focused prose ✨ — naïve façade.";
        let target = "✨ focused prose ✨";
        let start = text.find(target).unwrap();
        let anchor = CommentAnchor::from_text_range(text, start..start + target.len());
        let modified = format!("Intro 🌍\n{text}");
        let resolved = reanchor_in_text(&modified, &anchor).unwrap();
        assert_eq!(&modified[resolved], target);
    }

    #[test]
    fn comments_survive_vault_rename_and_move() {
        let (vault, dir) = temp_vault();
        vault
            .create_note("", "draft", "A clean sentence to comment on.")
            .unwrap();
        vault.create_folder("", "chapters").unwrap();

        let doc_key = vault.get_or_create_doc_key("draft.md").unwrap();
        let buf = TextBuffer::from_str("A clean sentence to comment on.");
        let mut mgr = DocumentComments::new();
        mgr.add_comment(&buf, 2..16, "Keep this!".into()).unwrap();
        save_comments_sidecar(&vault, &doc_key, &mgr.to_sidecar(&buf)).unwrap();

        // Rename & move the note inside the vault.
        vault.rename_entry("draft.md", "chapter-one").unwrap();
        vault.move_entry("chapter-one.md", "chapters").unwrap();

        let migrated_key = vault
            .doc_key_for_path("chapters/chapter-one.md")
            .unwrap()
            .expect("doc-key should follow rename + move");
        assert_eq!(migrated_key, doc_key);

        let sidecar = load_comments_sidecar(&vault, &migrated_key).unwrap();
        assert_eq!(sidecar.comments.len(), 1);
        assert_eq!(sidecar.comments[0].body, "Keep this!");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_overlap_edits_and_resolve_filtering_work_cleanly() {
        let mut buf = TextBuffer::from_str("One two three four five.");
        let mut mgr = DocumentComments::new();
        let start = buf.text().find("three").unwrap();
        let id = mgr
            .add_comment(&buf, start..start + "three".len(), "Note".into())
            .unwrap();

        // Partial overlap deleting "two th" trims left edge to "ree".
        let del_start = buf.text().find("two").unwrap();
        buf.replace_range(del_start..start + 2, "");
        mgr.sync_with_buffer(&buf);
        let r = mgr.get(&id).unwrap().resolved_range.clone().unwrap();
        assert_eq!(buf.slice_bytes(r), "ree");

        // Resolve/reopen filtering and body update.
        assert!(mgr.update_body(&id, "Updated note".into()));
        assert_eq!(mgr.get(&id).unwrap().record.body, "Updated note");
        assert_eq!(mgr.toggle_resolved(&id), Some(true));
        assert_eq!(mgr.open_count(), 0);
        assert_eq!(mgr.resolved_count(), 1);
        assert!(mgr.anchored_comments(false).is_empty());
        assert_eq!(mgr.anchored_comments(true).len(), 1);
    }

    #[test]
    fn fifty_thousand_word_fuzzy_reanchor_is_fast() {
        let doc = crate::buffer::generate_synthetic_markdown(50_000);
        let target = "The quiet discipline of **focused writing** depends on removing every visual distraction";
        let pos = doc.rfind(target).unwrap();
        let anchor = CommentAnchor::from_text_range(&doc, pos..pos + target.len());

        // Simulate an external edit at the top of the 50k-word file.
        let modified = format!("<!-- header -->\nAdded opening paragraph externally.\n\n{doc}");
        let t0 = std::time::Instant::now();
        let resolved = reanchor_in_text(&modified, &anchor).unwrap();
        let elapsed = t0.elapsed();
        assert_eq!(&modified[resolved], target);
        assert!(
            elapsed.as_millis() < 250,
            "50k-word re-anchoring took too long: {elapsed:?}"
        );
    }
}
