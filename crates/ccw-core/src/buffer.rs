//! Rope-backed text buffer with cursor/selection, insert-session undo/redo,
//! incremental line-edit tracking, atomic file persistence, and UTF-16 offset mapping.

use ropey::Rope;
use std::collections::VecDeque;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

const MAX_LINE_EDIT_LOG: usize = 256;

static NEXT_DOC_ID: AtomicU64 = AtomicU64::new(1);

fn next_doc_id() -> u64 {
    NEXT_DOC_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Error)]
pub enum BufferIoError {
    #[error("buffer has no associated file path")]
    NoFilePath,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Content fingerprint of the file text as of our last disk read or write.
///
/// Uses byte length plus two independent 64-bit hashes (FNV-1a and Murmur-style
/// splitmix fold) so delayed FSEvents from our own saves or metadata-only OS
/// touches never trigger false "File changed externally on disk" warnings even
/// if the user kept typing after an auto-save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiskFingerprint {
    len: usize,
    hash_a: u64,
    hash_b: u64,
}

impl DiskFingerprint {
    fn of_str(text: &str) -> Self {
        const FNV_OFFSET: u64 = 0xcbf29ce484222325;
        const FNV_PRIME: u64 = 0x00000100000001b3;
        let bytes = text.as_bytes();
        let mut h1: u64 = FNV_OFFSET;
        let mut h2: u64 = 0x9e3779b97f4a7c15 ^ (bytes.len() as u64);
        for &b in bytes {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(FNV_PRIME);

            h2 = h2.rotate_left(7) ^ u64::from(b);
            h2 = h2.wrapping_mul(0xbf58476d1ce4e5b9);
        }
        // Final avalanche mix on h2.
        h2 ^= h2 >> 30;
        h2 = h2.wrapping_mul(0xbf58476d1ce4e5b9);
        h2 ^= h2 >> 27;
        h2 = h2.wrapping_mul(0x94d049bb133111eb);
        h2 ^= h2 >> 31;

        Self {
            len: bytes.len(),
            hash_a: h1,
            hash_b: h2,
        }
    }
}

/// Classification of an incoming FSEvents modification for the active document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalDiskChange {
    /// Disk content matches our last read/write or matches the current buffer text.
    NoChange,
    /// Disk content genuinely changed externally and the buffer has no local unsaved edits.
    ReloadClean,
    /// Disk content genuinely changed externally while the buffer also has local unsaved edits.
    Conflict,
}

/// A byte-offset selection in the buffer (`anchor` may be before or after `head`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub const fn collapsed(offset: usize) -> Self {
        Self {
            anchor: offset,
            head: offset,
        }
    }

    pub const fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    pub const fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    pub fn range(self) -> Range<usize> {
        if self.anchor <= self.head {
            self.anchor..self.head
        } else {
            self.head..self.anchor
        }
    }
}

/// Describes a single mutation's effect on logical line indices so downstream
/// caches (e.g. per-paragraph soft-wrap layout) can splice only affected lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineEdit {
    /// Revision immediately after this line edit was applied.
    pub revision: u64,
    /// First logical line index touched by the edit.
    pub start_line: usize,
    /// Number of logical lines spanned by the replaced range before the edit (>= 1).
    pub old_line_count: usize,
    /// Number of logical lines spanned by the replacement after the edit (>= 1).
    pub new_line_count: usize,
}

/// Describes a single mutation's exact byte range replacement so downstream
/// offset-tracked structures (such as live comment anchors) can stay synchronized
/// in O(1) without scanning the entire buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteEdit {
    /// Revision immediately after this byte edit was applied.
    pub revision: u64,
    /// Starting UTF-8 byte offset of the edit.
    pub byte_offset: usize,
    /// Number of UTF-8 bytes removed starting at `byte_offset`.
    pub deleted_len: usize,
    /// Number of UTF-8 bytes inserted at `byte_offset`.
    pub inserted_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EditOp {
    /// Byte offset where the edit occurred.
    byte_offset: usize,
    /// Text removed during the forward edit.
    deleted: String,
    /// Text inserted during the forward edit.
    inserted: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UndoGroup {
    ops: Vec<EditOp>,
    selection_before: Selection,
    selection_after: Selection,
    saved_revision_match_before: bool,
}

/// Pure Rust rope-backed document buffer.
#[derive(Debug, Clone)]
pub struct TextBuffer {
    /// Unique identifier distinguishing this buffer instance from any other opened document.
    doc_id: u64,
    rope: Rope,
    path: Option<PathBuf>,
    selection: Selection,
    /// Strictly monotonic edit counter used for cache invalidation & async workers.
    revision: u64,
    /// Revision corresponding to the most recently saved content (or `None` if
    /// undo/redo branched away from the saved state).
    saved_revision: Option<u64>,
    /// Fingerprint of the normalized (BOM-stripped) text as of the last open, reload, or save.
    last_disk_fingerprint: Option<DiskFingerprint>,
    undo_stack: Vec<UndoGroup>,
    redo_stack: Vec<UndoGroup>,
    active_group: Option<UndoGroup>,
    /// Bounded recent line-edit log for O(1) incremental layout cache splicing.
    line_edit_log: VecDeque<LineEdit>,
    /// Bounded recent byte-edit log for O(1) live comment anchor offset tracking.
    byte_edit_log: VecDeque<ByteEdit>,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextBuffer {
    pub fn new() -> Self {
        Self::from_str("")
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Self {
        Self {
            doc_id: next_doc_id(),
            rope: Rope::from_str(text),
            path: None,
            selection: Selection::collapsed(0),
            revision: 0,
            saved_revision: Some(0),
            last_disk_fingerprint: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            active_group: None,
            line_edit_log: VecDeque::new(),
            byte_edit_log: VecDeque::new(),
        }
    }

    /// Unique identifier for this buffer instance (used by caches to detect document swaps).
    pub fn doc_id(&self) -> u64 {
        self.doc_id
    }

    /// Load a UTF-8 Markdown document from disk (stripping an optional leading UTF-8 BOM
    /// so macOS CoreText glyph indices stay aligned with UTF-8 byte offsets).
    pub fn open_file(path: impl Into<PathBuf>) -> Result<Self, BufferIoError> {
        let path = path.into();
        let raw = fs::read_to_string(&path)?;
        let text = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        let mut buf = Self::from_str(text);
        buf.path = Some(path);
        buf.last_disk_fingerprint = Some(DiskFingerprint::of_str(text));
        Ok(buf)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn set_path(&mut self, path: Option<PathBuf>) {
        self.path = path;
    }

    /// Save atomically to the buffer's current file path.
    pub fn save(&mut self) -> Result<(), BufferIoError> {
        let path = self.path.clone().ok_or(BufferIoError::NoFilePath)?;
        let fp = self.write_atomic(&path)?;
        self.last_disk_fingerprint = Some(fp);
        self.mark_saved();
        Ok(())
    }

    /// Save atomically to a new file path and update `self.path`.
    pub fn save_as(&mut self, path: impl Into<PathBuf>) -> Result<(), BufferIoError> {
        let path = path.into();
        let fp = self.write_atomic(&path)?;
        self.path = Some(path);
        self.last_disk_fingerprint = Some(fp);
        self.mark_saved();
        Ok(())
    }

    /// Reload contents cleanly from disk, resetting undo history and incrementing revision.
    pub fn reload_from_disk(&mut self) -> Result<(), BufferIoError> {
        let path = self.path.clone().ok_or(BufferIoError::NoFilePath)?;
        let raw = fs::read_to_string(&path)?;
        let text = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        self.rope = Rope::from_str(text);
        let cursor = self.clamp_to_char_boundary(self.selection.head);
        self.selection = Selection::collapsed(cursor);
        self.revision = self.revision.wrapping_add(1);
        self.saved_revision = Some(self.revision);
        self.last_disk_fingerprint = Some(DiskFingerprint::of_str(text));
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.active_group = None;
        self.line_edit_log.clear();
        self.byte_edit_log.clear();
        Ok(())
    }

    /// Classify a disk snapshot read after an FSEvents `FileModified` notification.
    ///
    /// Strips an optional leading UTF-8 BOM to match [`open_file`] / [`reload_from_disk`].
    /// Returns [`ExternalDiskChange::NoChange`] when disk contents still match what we last
    /// opened, reloaded, or saved (e.g., delayed FSEvents arriving after an auto-save while
    /// the user kept typing, or metadata-only OS touches), or when disk contents already
    /// match the current in-memory buffer.
    pub fn classify_external_disk_content(&self, raw_disk_text: &str) -> ExternalDiskChange {
        let disk_text = raw_disk_text
            .strip_prefix('\u{FEFF}')
            .unwrap_or(raw_disk_text);
        let disk_fp = DiskFingerprint::of_str(disk_text);

        if self.last_disk_fingerprint == Some(disk_fp) {
            return ExternalDiskChange::NoChange;
        }
        if disk_text == self.text() {
            return ExternalDiskChange::NoChange;
        }
        if !self.is_dirty() {
            ExternalDiskChange::ReloadClean
        } else {
            ExternalDiskChange::Conflict
        }
    }

    /// Record that `raw_disk_text` is the current known on-disk content (used when an
    /// external write happens to match the in-memory buffer).
    pub fn record_disk_sync(&mut self, raw_disk_text: &str) {
        let disk_text = raw_disk_text
            .strip_prefix('\u{FEFF}')
            .unwrap_or(raw_disk_text);
        self.last_disk_fingerprint = Some(DiskFingerprint::of_str(disk_text));
    }

    fn write_atomic(&self, path: &Path) -> Result<DiskFingerprint, BufferIoError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = self.text();
        let fp = DiskFingerprint::of_str(&content);
        let tmp_name = format!(
            ".{}.{}.ccwtmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("document"),
            uuid::Uuid::new_v4()
        );
        let tmp_path = path.with_file_name(tmp_name);
        match fs::write(&tmp_path, &content).and_then(|()| fs::rename(&tmp_path, path)) {
            Ok(()) => Ok(fp),
            Err(_) => {
                let _ = fs::remove_file(&tmp_path);
                fs::write(path, content)?;
                Ok(fp)
            }
        }
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Cheap O(1) structural clone of the underlying `Rope` for background workers.
    pub fn rope_snapshot(&self) -> (Rope, u64) {
        (self.rope.clone(), self.revision)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_revision != Some(self.revision)
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = Some(self.revision);
    }

    /// Return the sequence of line edits strictly newer than `since_revision`,
    /// or `None` if the cache is too far behind (or after a full reload) and
    /// should rebuild its line table from scratch.
    pub fn line_edits_since(&self, since_revision: u64) -> Option<Vec<LineEdit>> {
        if since_revision == self.revision {
            return Some(Vec::new());
        }
        let first = self.line_edit_log.front()?;
        // Every revision increments by 1 per mutation; if our oldest logged edit
        // starts after `since_revision + 1`, we missed edits and must rebuild.
        if first.revision > since_revision.saturating_add(1) {
            return None;
        }
        let edits: Vec<LineEdit> = self
            .line_edit_log
            .iter()
            .copied()
            .filter(|e| e.revision > since_revision)
            .collect();
        if edits.last().map(|e| e.revision) == Some(self.revision) {
            Some(edits)
        } else {
            None
        }
    }

    /// Return the sequence of byte edits strictly newer than `since_revision`,
    /// or `None` if the consumer is too far behind (or after a full reload) and
    /// should re-anchor from scratch.
    pub fn byte_edits_since(&self, since_revision: u64) -> Option<Vec<ByteEdit>> {
        if since_revision == self.revision {
            return Some(Vec::new());
        }
        let first = self.byte_edit_log.front()?;
        if first.revision > since_revision.saturating_add(1) {
            return None;
        }
        let edits: Vec<ByteEdit> = self
            .byte_edit_log
            .iter()
            .copied()
            .filter(|e| e.revision > since_revision)
            .collect();
        if edits.last().map(|e| e.revision) == Some(self.revision) {
            Some(edits)
        } else {
            None
        }
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn slice_bytes(&self, range: Range<usize>) -> String {
        let start = self.clamp_to_char_boundary(range.start);
        let end = self.clamp_to_char_boundary(range.end).max(start);
        let start_char = self.rope.byte_to_char(start);
        let end_char = self.rope.byte_to_char(end);
        self.rope.slice(start_char..end_char).to_string()
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn cursor(&self) -> usize {
        self.selection.head
    }

    pub fn set_cursor(&mut self, byte_offset: usize) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        self.selection = Selection::collapsed(clamped);
    }

    pub fn set_selection(&mut self, selection: Selection) {
        self.selection = Selection::new(
            self.clamp_to_char_boundary(selection.anchor),
            self.clamp_to_char_boundary(selection.head),
        );
    }

    pub fn select_all(&mut self) {
        self.selection = Selection::new(0, self.len_bytes());
    }

    /// Clamp a byte offset into `0..=len_bytes()` on a valid UTF-8 char boundary.
    pub fn clamp_to_char_boundary(&self, byte_offset: usize) -> usize {
        let clamped = byte_offset.min(self.rope.len_bytes());
        let char_idx = self.rope.byte_to_char(clamped);
        self.rope.char_to_byte(char_idx)
    }

    /// O(log N) conversion from UTF-8 byte offset to UTF-16 code-unit offset (for macOS IME).
    pub fn byte_to_utf16_offset(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let char_idx = self.rope.byte_to_char(clamped);
        self.rope.char_to_utf16_cu(char_idx)
    }

    /// O(log N) conversion from UTF-16 code-unit offset to UTF-8 byte offset.
    pub fn utf16_to_byte_offset(&self, utf16_offset: usize) -> usize {
        let clamped = utf16_offset.min(self.rope.len_utf16_cu());
        let char_idx = self.rope.utf16_cu_to_char(clamped);
        self.rope.char_to_byte(char_idx)
    }

    pub fn byte_range_to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.byte_to_utf16_offset(range.start)..self.byte_to_utf16_offset(range.end)
    }

    pub fn utf16_range_to_byte(&self, range: Range<usize>) -> Range<usize> {
        self.utf16_to_byte_offset(range.start)..self.utf16_to_byte_offset(range.end)
    }

    /// Move a byte offset left by one Unicode scalar value (`char`).
    pub fn prev_char_boundary(&self, byte_offset: usize) -> usize {
        let byte_offset = self.clamp_to_char_boundary(byte_offset);
        let char_idx = self.rope.byte_to_char(byte_offset);
        if char_idx == 0 {
            0
        } else {
            self.rope.char_to_byte(char_idx - 1)
        }
    }

    /// Move a byte offset right by one Unicode scalar value (`char`).
    pub fn next_char_boundary(&self, byte_offset: usize) -> usize {
        let byte_offset = self.clamp_to_char_boundary(byte_offset);
        let char_idx = self.rope.byte_to_char(byte_offset);
        if char_idx >= self.rope.len_chars() {
            self.rope.len_bytes()
        } else {
            self.rope.char_to_byte(char_idx + 1)
        }
    }

    pub fn byte_to_line(&self, byte_offset: usize) -> usize {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        self.rope.byte_to_line(clamped)
    }

    pub fn line_to_byte(&self, line_idx: usize) -> usize {
        let clamped = line_idx.min(self.rope.len_lines().saturating_sub(1));
        self.rope.line_to_byte(clamped)
    }

    /// Full byte range of `line_idx`, including any trailing newline.
    pub fn line_byte_range(&self, line_idx: usize) -> Range<usize> {
        if line_idx >= self.rope.len_lines() {
            let end = self.len_bytes();
            return end..end;
        }
        let start = self.rope.line_to_byte(line_idx);
        let end = if line_idx + 1 < self.rope.len_lines() {
            self.rope.line_to_byte(line_idx + 1)
        } else {
            self.len_bytes()
        };
        start..end
    }

    /// Byte range of `line_idx` excluding trailing `\n` or `\r\n`.
    pub fn line_content_byte_range(&self, line_idx: usize) -> Range<usize> {
        let range = self.line_byte_range(line_idx);
        let line_slice = self
            .rope
            .line(line_idx.min(self.len_lines().saturating_sub(1)));
        let mut end = range.end;
        let len_chars = line_slice.len_chars();
        if len_chars > 0 && line_slice.char(len_chars - 1) == '\n' {
            end -= 1;
            if len_chars > 1 && line_slice.char(len_chars - 2) == '\r' {
                end -= 1;
            }
        }
        range.start..end.max(range.start)
    }

    /// Return `(line_index, byte_offset_within_line)` for a document byte offset.
    pub fn byte_to_line_col(&self, byte_offset: usize) -> (usize, usize) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let line = self.rope.byte_to_line(clamped);
        let line_start = self.rope.line_to_byte(line);
        (line, clamped - line_start)
    }

    /// Return the content of `line_idx` without its trailing `\n` or `\r\n`.
    pub fn line_text(&self, line_idx: usize) -> String {
        if line_idx >= self.rope.len_lines() {
            return String::new();
        }
        let mut s = self.rope.line(line_idx).to_string();
        if s.ends_with('\n') {
            s.pop();
            if s.ends_with('\r') {
                s.pop();
            }
        }
        s
    }

    /// Return the byte range of the word surrounding `byte_offset` (for double-click selection).
    pub fn word_range_at(&self, byte_offset: usize) -> Range<usize> {
        if self.is_empty() {
            return 0..0;
        }
        let clamped = self.clamp_to_char_boundary(byte_offset);
        let mut char_idx = self.rope.byte_to_char(clamped);
        if char_idx >= self.rope.len_chars() {
            char_idx = self.rope.len_chars().saturating_sub(1);
        }

        let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
        let ch = self.rope.char(char_idx);
        let target_word = is_word_char(ch);
        let target_ws = ch.is_whitespace() && ch != '\n';

        let mut start = char_idx;
        while start > 0 {
            let prev = self.rope.char(start - 1);
            if prev == '\n' {
                break;
            }
            let same_class = if target_word {
                is_word_char(prev)
            } else if target_ws {
                prev.is_whitespace()
            } else {
                !is_word_char(prev) && !prev.is_whitespace()
            };
            if same_class {
                start -= 1;
            } else {
                break;
            }
        }

        let mut end = char_idx + 1;
        let total = self.rope.len_chars();
        while end < total {
            let next = self.rope.char(end);
            if next == '\n' {
                break;
            }
            let same_class = if target_word {
                is_word_char(next)
            } else if target_ws {
                next.is_whitespace()
            } else {
                !is_word_char(next) && !next.is_whitespace()
            };
            if same_class {
                end += 1;
            } else {
                break;
            }
        }

        self.rope.char_to_byte(start)..self.rope.char_to_byte(end)
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && !self.selection.is_empty() {
            let start = self.selection.range().start;
            self.selection = Selection::collapsed(start);
            return;
        }
        let next = self.prev_char_boundary(self.selection.head);
        self.move_head(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && !self.selection.is_empty() {
            let end = self.selection.range().end;
            self.selection = Selection::collapsed(end);
            return;
        }
        let next = self.next_char_boundary(self.selection.head);
        self.move_head(next, extend);
    }

    /// Move cursor left to the start of the current/previous word (macOS Option+Left).
    pub fn move_word_left(&mut self, extend: bool) {
        let total = self.rope.len_chars();
        if total == 0 {
            self.move_head(0, extend);
            return;
        }
        let mut idx = self.rope.byte_to_char(self.selection.head).min(total);
        while idx > 0 && self.rope.char(idx - 1).is_whitespace() {
            idx -= 1;
        }
        if idx > 0 {
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            let target_word = is_word(self.rope.char(idx - 1));
            while idx > 0 {
                let prev = self.rope.char(idx - 1);
                if prev.is_whitespace() || is_word(prev) != target_word {
                    break;
                }
                idx -= 1;
            }
        }
        let next = self.rope.char_to_byte(idx);
        self.move_head(next, extend);
    }

    /// Move cursor right to the end of the current/next word (macOS Option+Right).
    pub fn move_word_right(&mut self, extend: bool) {
        let total = self.rope.len_chars();
        if total == 0 {
            self.move_head(0, extend);
            return;
        }
        let mut idx = self.rope.byte_to_char(self.selection.head).min(total);
        while idx < total && self.rope.char(idx).is_whitespace() {
            idx += 1;
        }
        if idx < total {
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            let target_word = is_word(self.rope.char(idx));
            while idx < total {
                let ch = self.rope.char(idx);
                if ch.is_whitespace() || is_word(ch) != target_word {
                    break;
                }
                idx += 1;
            }
        }
        let next = self.rope.char_to_byte(idx);
        self.move_head(next, extend);
    }

    pub fn move_line_start(&mut self, extend: bool) {
        let line = self.byte_to_line(self.selection.head);
        let start = self.line_content_byte_range(line).start;
        self.move_head(start, extend);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        let line = self.byte_to_line(self.selection.head);
        let end = self.line_content_byte_range(line).end;
        self.move_head(end, extend);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.move_head(0, extend);
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        let end = self.len_bytes();
        self.move_head(end, extend);
    }

    pub fn move_head(&mut self, byte_offset: usize, extend: bool) {
        let clamped = self.clamp_to_char_boundary(byte_offset);
        if extend {
            self.selection.head = clamped;
        } else {
            self.selection = Selection::collapsed(clamped);
        }
    }

    /// Begin an undo group (e.g., entering Vim Insert mode). All subsequent edits
    /// are coalesced into a single undoable step until [`Self::end_edit_group`].
    pub fn begin_edit_group(&mut self) {
        if self.active_group.is_none() {
            self.active_group = Some(UndoGroup {
                ops: Vec::new(),
                selection_before: self.selection,
                selection_after: self.selection,
                saved_revision_match_before: !self.is_dirty(),
            });
        }
    }

    /// Close the current undo group and push it onto the undo stack if non-empty.
    pub fn end_edit_group(&mut self) {
        if let Some(mut group) = self.active_group.take()
            && !group.ops.is_empty()
        {
            group.selection_after = self.selection;
            self.undo_stack.push(group);
        }
    }

    fn apply_raw_replace(&mut self, start_byte: usize, end_byte: usize, replacement: &str) {
        let start_line = self.rope.byte_to_line(start_byte);
        let end_line_before = self.rope.byte_to_line(end_byte);
        let old_line_count = end_line_before - start_line + 1;

        let start_char = self.rope.byte_to_char(start_byte);
        let end_char = self.rope.byte_to_char(end_byte);
        if start_char < end_char {
            self.rope.remove(start_char..end_char);
        }
        if !replacement.is_empty() {
            self.rope.insert(start_char, replacement);
        }

        let new_end_byte = start_byte + replacement.len();
        let end_line_after = self.rope.byte_to_line(new_end_byte);
        let new_line_count = end_line_after - start_line + 1;

        self.revision = self.revision.wrapping_add(1);
        if self.line_edit_log.len() >= MAX_LINE_EDIT_LOG {
            self.line_edit_log.pop_front();
        }
        self.line_edit_log.push_back(LineEdit {
            revision: self.revision,
            start_line,
            old_line_count,
            new_line_count,
        });
        if self.byte_edit_log.len() >= MAX_LINE_EDIT_LOG {
            self.byte_edit_log.pop_front();
        }
        self.byte_edit_log.push_back(ByteEdit {
            revision: self.revision,
            byte_offset: start_byte,
            deleted_len: end_byte.saturating_sub(start_byte),
            inserted_len: replacement.len(),
        });
    }

    /// Replace `range` (in byte offsets) with `replacement`, updating cursor to the end of inserted text.
    pub fn replace_range(&mut self, range: Range<usize>, replacement: &str) {
        let start = self.clamp_to_char_boundary(range.start);
        let end = self.clamp_to_char_boundary(range.end).max(start);

        if start == end && replacement.is_empty() {
            return;
        }

        let start_char = self.rope.byte_to_char(start);
        let end_char = self.rope.byte_to_char(end);
        let deleted = self.rope.slice(start_char..end_char).to_string();

        if deleted == replacement {
            self.selection = Selection::collapsed(start + replacement.len());
            return;
        }

        let selection_before = self.selection;
        let was_clean = !self.is_dirty();

        self.apply_raw_replace(start, end, replacement);

        let new_cursor = start + replacement.len();
        self.selection = Selection::collapsed(new_cursor);
        self.redo_stack.clear();

        let op = EditOp {
            byte_offset: start,
            deleted,
            inserted: replacement.to_string(),
        };

        if let Some(group) = self.active_group.as_mut() {
            group.ops.push(op);
            group.selection_after = self.selection;
        } else {
            self.undo_stack.push(UndoGroup {
                ops: vec![op],
                selection_before,
                selection_after: self.selection,
                saved_revision_match_before: was_clean,
            });
        }
    }

    /// Insert `text` at the current selection (replacing any selected range).
    pub fn insert_at_selection(&mut self, text: &str) {
        let range = self.selection.range();
        self.replace_range(range, text);
    }

    /// Delete the selected range, or one character before the cursor if selection is empty.
    pub fn backspace(&mut self) {
        if !self.selection.is_empty() {
            let range = self.selection.range();
            self.replace_range(range, "");
        } else if self.selection.head > 0 {
            let start = self.prev_char_boundary(self.selection.head);
            let end = self.selection.head;
            self.replace_range(start..end, "");
        }
    }

    /// Delete the selected range, or one character after the cursor if selection is empty.
    pub fn delete_forward(&mut self) {
        if !self.selection.is_empty() {
            let range = self.selection.range();
            self.replace_range(range, "");
        } else if self.selection.head < self.len_bytes() {
            let start = self.selection.head;
            let end = self.next_char_boundary(start);
            self.replace_range(start..end, "");
        }
    }

    pub fn selected_text(&self) -> String {
        let range = self.selection.range();
        if range.is_empty() {
            return String::new();
        }
        self.slice_bytes(range)
    }

    /// Undo the most recent edit group. Returns `true` if state changed.
    pub fn undo(&mut self) -> bool {
        self.end_edit_group();
        let Some(group) = self.undo_stack.pop() else {
            return false;
        };

        for op in group.ops.iter().rev() {
            self.apply_raw_replace(
                op.byte_offset,
                op.byte_offset + op.inserted.len(),
                &op.deleted,
            );
        }

        self.selection = group.selection_before;
        if group.saved_revision_match_before {
            self.saved_revision = Some(self.revision);
        }
        self.redo_stack.push(group);
        true
    }

    /// Redo the most recently undone edit group. Returns `true` if state changed.
    pub fn redo(&mut self) -> bool {
        self.end_edit_group();
        let Some(group) = self.redo_stack.pop() else {
            return false;
        };

        for op in &group.ops {
            self.apply_raw_replace(
                op.byte_offset,
                op.byte_offset + op.deleted.len(),
                &op.inserted,
            );
        }

        self.selection = group.selection_after;
        self.undo_stack.push(group);
        true
    }
}

/// Generate a realistic synthetic Markdown document of approximately `target_words`
/// words (headings, prose paragraphs, lists, blockquotes, inline formatting, code)
/// for benchmarking 50,000-word performance.
pub fn generate_synthetic_markdown(target_words: usize) -> String {
    const PARAGRAPHS: &[&str] = &[
        "The quiet discipline of **focused writing** depends on removing every visual distraction until only thought and language remain on the page. When a sentence flows without friction, the *rhythm* of editing feels almost effortless.",
        "In a long manuscript spanning tens of thousands of words, latency compounds quickly. Even a subtle stutter while scrolling or typing breaks concentration, which is why viewport-scoped layout and incremental caching matter so deeply.",
        "> Good prose is like a windowpane. Keep the tools tucked cleanly out of sight until the moment you reach for them.",
        "- Draft freely with `ropey` keeping insertions and deletions logarithmic.\n- Proof locally with Harper without ever sending private drafts over the network.\n- Keep every `.md` file 100% pure plain text so version control stays clean.",
        "Across chapters and revisions, small structural shifts accumulate: a paragraph trimmed here, a heading promoted there, an archived passage saved for later reconsideration in another essay or section.",
    ];

    let mut out = String::with_capacity(target_words * 7);
    out.push_str("---\ntitle: Synthetic Manuscript Fixture\nauthor: CC Writer Benchmark\n---\n\n");
    out.push_str("# Synthetic Manuscript\n\n");

    let mut words = 4usize;
    let mut section = 1usize;
    let mut para_idx = 0usize;

    while words < target_words {
        if para_idx.is_multiple_of(8) {
            let heading = format!("## Section {section}: Reflections on Craft and Clarity\n\n");
            words += 7;
            section += 1;
            out.push_str(&heading);
        }
        let p = PARAGRAPHS[para_idx % PARAGRAPHS.len()];
        out.push_str(p);
        out.push_str("\n\n");
        words += p.split_whitespace().count();
        para_idx += 1;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn insert_backspace_and_utf8_boundaries() {
        let mut buf = TextBuffer::from_str("Hello 🌍!");
        buf.set_cursor("Hello 🌍".len());
        buf.backspace();
        assert_eq!(buf.text(), "Hello !");
        buf.insert_at_selection("✨");
        assert_eq!(buf.text(), "Hello ✨!");
        assert!(buf.is_dirty());
    }

    #[test]
    fn utf16_offset_mapping_handles_surrogate_pairs() {
        // "A🌍B" -> UTF-8 bytes: A(1) + 🌍(4) + B(1) = 6 bytes
        //         UTF-16 units: A(1) + 🌍(2) + B(1) = 4 code units
        let buf = TextBuffer::from_str("A🌍B");
        assert_eq!(buf.byte_to_utf16_offset(0), 0);
        assert_eq!(buf.byte_to_utf16_offset(1), 1);
        assert_eq!(buf.byte_to_utf16_offset(5), 3);
        assert_eq!(buf.byte_to_utf16_offset(6), 4);

        assert_eq!(buf.utf16_to_byte_offset(0), 0);
        assert_eq!(buf.utf16_to_byte_offset(1), 1);
        assert_eq!(buf.utf16_to_byte_offset(3), 5);
        assert_eq!(buf.utf16_to_byte_offset(4), 6);
    }

    #[test]
    fn edit_groups_undo_and_redo_cleanly() {
        let mut buf = TextBuffer::from_str("Hello");
        buf.set_cursor(5);
        buf.begin_edit_group();
        buf.insert_at_selection(" ");
        buf.insert_at_selection("World");
        buf.end_edit_group();

        assert_eq!(buf.text(), "Hello World");
        assert!(buf.is_dirty());

        assert!(buf.undo());
        assert_eq!(buf.text(), "Hello");
        assert!(!buf.is_dirty());

        assert!(buf.redo());
        assert_eq!(buf.text(), "Hello World");
        assert!(buf.is_dirty());
    }

    #[test]
    fn line_edit_log_tracks_splices_accurately() {
        let mut buf = TextBuffer::from_str("line 0\nline 1\nline 2");
        let rev0 = buf.revision();
        assert_eq!(buf.len_lines(), 3);

        // Insert a newline inside line 1 -> 1 line becomes 2 lines.
        let line1_start = buf.line_to_byte(1);
        buf.replace_range(line1_start + 4..line1_start + 4, "\ninserted");
        assert_eq!(buf.len_lines(), 4);

        let edits = buf.line_edits_since(rev0).expect("incremental edits");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].start_line, 1);
        assert_eq!(edits[0].old_line_count, 1);
        assert_eq!(edits[0].new_line_count, 2);

        // Undo collapses the 2 lines back to 1 line.
        let rev1 = buf.revision();
        assert!(buf.undo());
        assert_eq!(buf.len_lines(), 3);
        let undo_edits = buf.line_edits_since(rev1).expect("undo edit");
        assert_eq!(undo_edits.len(), 1);
        assert_eq!(undo_edits[0].start_line, 1);
        assert_eq!(undo_edits[0].old_line_count, 2);
        assert_eq!(undo_edits[0].new_line_count, 1);
    }

    #[test]
    fn word_range_selection_and_line_navigation() {
        let mut buf = TextBuffer::from_str("alpha beta_two  gamma\nsecond");
        assert_eq!(buf.word_range_at(7), 6..14);
        assert_eq!(buf.slice_bytes(buf.word_range_at(7)), "beta_two");

        buf.set_cursor(7);
        buf.move_line_end(false);
        assert_eq!(buf.cursor(), 21);
        buf.move_line_start(true);
        assert_eq!(buf.selected_text(), "alpha beta_two  gamma");
    }

    #[test]
    fn word_left_and_right_navigation_with_unicode() {
        let mut buf = TextBuffer::from_str("café, naïve  world");
        buf.set_cursor(0);
        buf.move_word_right(false);
        assert_eq!(&buf.text()[..buf.cursor()], "café");
        buf.move_word_right(false);
        assert_eq!(&buf.text()[..buf.cursor()], "café,");
        buf.move_word_right(false);
        assert_eq!(&buf.text()[..buf.cursor()], "café, naïve");
        buf.move_word_right(false);
        assert_eq!(buf.cursor(), buf.len_bytes());

        buf.move_word_left(false);
        assert_eq!(&buf.text()[buf.cursor()..], "world");
        buf.move_word_left(true);
        assert_eq!(buf.selected_text(), "naïve  ");
        buf.move_word_left(false);
        assert_eq!(&buf.text()[buf.cursor()..], ", naïve  world");
        buf.move_word_left(false);
        assert_eq!(buf.cursor(), 0);
    }

    #[test]
    fn atomic_save_and_reload_round_trip() {
        let path = std::env::temp_dir().join(format!("ccw_buf_{}.md", uuid::Uuid::new_v4()));
        let mut buf = TextBuffer::from_str("# Draft\n\nInitial text.\n");
        buf.save_as(&path).unwrap();
        assert!(!buf.is_dirty());

        let reopened = TextBuffer::open_file(&path).unwrap();
        assert_eq!(reopened.text(), "# Draft\n\nInitial text.\n");
        assert!(!reopened.is_dirty());

        fs::write(&path, "# Draft\n\nExternal update.\n").unwrap();
        let mut reloaded = reopened;
        reloaded.reload_from_disk().unwrap();
        assert_eq!(reloaded.text(), "# Draft\n\nExternal update.\n");
        assert!(!reloaded.is_dirty());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn deterministic_pseudo_random_edit_undo_redo_invariants() {
        let mut buf = TextBuffer::from_str("Start line\nMiddle 🌍 line\nEnd line");
        let mut snapshots = vec![buf.text()];
        let mut seed: u64 = 0x5eed_cafe_1234_5678;
        let next_rand = |s: &mut u64| -> usize {
            *s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            (*s >> 33) as usize
        };

        let samples = ["x", "hello ", "\nnew line\n", "✨", "—", ""];
        for _ in 0..120 {
            let len = buf.len_bytes();
            let a = next_rand(&mut seed) % (len + 1);
            let b = next_rand(&mut seed) % (len + 1);
            let range = a.min(b)..a.max(b);
            let rep = samples[next_rand(&mut seed) % samples.len()];
            let before = buf.text();
            buf.replace_range(range, rep);
            if buf.text() != before {
                snapshots.push(buf.text());
            }
        }

        // Undo all the way back to initial text.
        for expected in snapshots.iter().rev().skip(1) {
            assert!(buf.undo());
            assert_eq!(&buf.text(), expected);
        }
        assert!(!buf.undo());
        assert!(!buf.is_dirty());

        // Redo all the way forward.
        for expected in snapshots.iter().skip(1) {
            assert!(buf.redo());
            assert_eq!(&buf.text(), expected);
        }
        assert!(!buf.redo());
    }

    #[test]
    fn fifty_thousand_word_markdown_fixture_edits_fast() {
        let doc = generate_synthetic_markdown(50_000);
        let word_count = doc.split_whitespace().count();
        assert!(word_count >= 50_000, "got {word_count} words");

        let mut buf = TextBuffer::from_str(&doc);
        let mid = buf.clamp_to_char_boundary(buf.len_bytes() / 2);
        buf.set_cursor(mid);

        let start = Instant::now();
        buf.begin_edit_group();
        for ch in "Inserting a sentence in the middle of a 50k word manuscript. ".chars() {
            let mut s = [0u8; 4];
            buf.insert_at_selection(ch.encode_utf8(&mut s));
        }
        buf.end_edit_group();
        let (_snapshot, _rev) = buf.rope_snapshot();
        buf.undo();
        let elapsed = start.elapsed();
        assert_eq!(buf.text(), doc);
        assert!(
            elapsed.as_millis() < 200,
            "50k-word edit+snapshot+undo took too long: {elapsed:?}"
        );
    }

    #[test]
    fn delayed_fsevent_after_autosave_while_typing_is_not_an_external_conflict() {
        let dir = std::env::temp_dir().join(format!("ccw-buf-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("draft.md");
        fs::write(&path, "Initial text").unwrap();

        let mut buf = TextBuffer::open_file(&path).unwrap();

        // User edits and auto-save writes to disk.
        buf.set_cursor(buf.len_bytes());
        buf.insert_at_selection(" plus first edit");
        buf.save().unwrap();
        let saved_on_disk = fs::read_to_string(&path).unwrap();

        // Before the delayed FSEvent arrives, user keeps typing!
        buf.insert_at_selection(" plus second edit");
        assert!(buf.is_dirty());

        // Delayed FSEvent from our own save arrives while disk still holds `saved_on_disk`.
        assert_eq!(
            buf.classify_external_disk_content(&saved_on_disk),
            ExternalDiskChange::NoChange
        );

        // Metadata-only touch while dirty (disk still matches last save) is also NoChange.
        assert_eq!(
            buf.classify_external_disk_content(&saved_on_disk),
            ExternalDiskChange::NoChange
        );

        // Genuine external edit while buffer is dirty -> Conflict.
        assert_eq!(
            buf.classify_external_disk_content("Edited externally by another app"),
            ExternalDiskChange::Conflict
        );

        // Genuine external edit while buffer is clean -> ReloadClean.
        buf.save().unwrap();
        assert!(!buf.is_dirty());
        assert_eq!(
            buf.classify_external_disk_content("Edited externally while clean"),
            ExternalDiskChange::ReloadClean
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bom_file_metadata_touch_is_not_treated_as_external_change() {
        let dir = std::env::temp_dir().join(format!("ccw-bom-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bom.md");
        fs::write(&path, "\u{FEFF}# Title\n\nBody").unwrap();

        let mut buf = TextBuffer::open_file(&path).unwrap();
        let raw_disk = fs::read_to_string(&path).unwrap();
        assert_eq!(
            buf.classify_external_disk_content(&raw_disk),
            ExternalDiskChange::NoChange
        );

        // Even after local edits, an unchanged BOM file on disk is still NoChange.
        buf.set_cursor(buf.len_bytes());
        buf.insert_at_selection(" more");
        assert_eq!(
            buf.classify_external_disk_content(&raw_disk),
            ExternalDiskChange::NoChange
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
