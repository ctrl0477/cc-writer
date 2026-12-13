//! Local Harper (`harper-core`) proofing engine for CC Writer.
//!
//! Pure Rust with zero GPUI dependency so frontmatter offset mapping, UTF-8
//! safety, dialect selection, per-rule toggles, custom dictionary merging,
//! suggestion application, and live byte-range adjustment are all unit-tested
//! headlessly.

use crate::buffer::{ByteEdit, TextBuffer};
use crate::config::{EnglishDialect, ProofingConfig};
use crate::markdown::scan_frontmatter;
use harper_core::linting::{FlatConfig, Lint, LintGroup, LintKind, Suggestion};
use harper_core::spell::{Dictionary, FstDictionary, MergedDictionary, MutableDictionary};
use harper_core::{Dialect, DialectFlags, DictWordMetadata, Document, remove_overlaps_map};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// High-level severity bucket mapped directly to `Theme::proof` tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    Spelling,
    Grammar,
    Style,
}

impl DiagnosticSeverity {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spelling => "Spelling",
            Self::Grammar => "Grammar",
            Self::Style => "Style",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Spelling => "Spell",
            Self::Grammar => "Gram",
            Self::Style => "Style",
        }
    }

    pub fn from_lint_kind(kind: LintKind) -> Self {
        match kind {
            LintKind::Spelling
            | LintKind::Typo
            | LintKind::Capitalization
            | LintKind::BoundaryError => Self::Spelling,
            LintKind::Grammar
            | LintKind::Agreement
            | LintKind::Punctuation
            | LintKind::WordOrder
            | LintKind::Nonstandard
            | LintKind::Usage
            | LintKind::Malapropism
            | LintKind::Eggcorn
            | LintKind::Regionalism => Self::Grammar,
            LintKind::Style
            | LintKind::Readability
            | LintKind::Redundancy
            | LintKind::Repetition
            | LintKind::Enhancement
            | LintKind::Formatting
            | LintKind::WordChoice
            | LintKind::Miscellaneous => Self::Style,
        }
    }
}

/// A concrete edit suggestion produced by Harper for a [`ProofDiagnostic`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProofSuggestion {
    ReplaceWith(String),
    InsertAfter(String),
    Remove,
}

impl ProofSuggestion {
    pub fn from_harper(suggestion: &Suggestion) -> Self {
        match suggestion {
            Suggestion::ReplaceWith(chars) => Self::ReplaceWith(chars.iter().collect()),
            Suggestion::InsertAfter(chars) => Self::InsertAfter(chars.iter().collect()),
            Suggestion::Remove => Self::Remove,
        }
    }

    /// Concise user-facing label for buttons and quick-fix lists.
    pub fn display_label(&self) -> String {
        match self {
            Self::ReplaceWith(text) => {
                if text.is_empty() {
                    "Remove".to_string()
                } else {
                    text.clone()
                }
            }
            Self::InsertAfter(text) => format!("+{text}"),
            Self::Remove => "Remove".to_string(),
        }
    }

    /// Compute the exact `(replace_byte_range, replacement_text)` edit for `diag_range`.
    pub fn edit_for_range(&self, diag_range: Range<usize>) -> (Range<usize>, String) {
        match self {
            Self::ReplaceWith(text) => (diag_range, text.clone()),
            Self::InsertAfter(text) => (diag_range.end..diag_range.end, text.clone()),
            Self::Remove => (diag_range, String::new()),
        }
    }
}

/// Stable per-document key used for ignoring a single Harper diagnostic instance
/// so it survives unrelated edits elsewhere in the file and app restarts without
/// suppressing different occurrences of the same rule.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IgnoreKey {
    pub rule: String,
    pub offending_text: String,
    pub context: String,
}

/// A single Harper proofing diagnostic mapped to exact full-document UTF-8 byte offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofDiagnostic {
    /// Exact half-open UTF-8 byte range inside the full document (including YAML frontmatter).
    pub byte_range: Range<usize>,
    /// 0-based logical line index inside the full document.
    pub line: usize,
    /// Severity bucket for theme underline/badge coloring.
    pub severity: DiagnosticSeverity,
    /// Human-readable Harper lint kind (e.g. `"Spelling"`, `"Grammar"`, `"Redundancy"`).
    pub kind_label: String,
    /// Harper rule identifier (e.g. `"SpellCheck"`, `"RepeatedWords"`).
    pub rule: String,
    /// Human-readable diagnostic explanation.
    pub message: String,
    /// Exact text slice in the document covered by `byte_range`.
    pub offending_text: String,
    /// Short surrounding snippet used for session-local "Ignore once" matching.
    pub context_snippet: String,
    /// Ordered replacement/removal/insertion suggestions.
    pub suggestions: Vec<ProofSuggestion>,
    /// Whether this diagnostic represents a word that can be added to a custom dictionary.
    pub can_add_to_dictionary: bool,
}

impl ProofDiagnostic {
    pub fn ignore_key(&self) -> IgnoreKey {
        IgnoreKey {
            rule: self.rule.clone(),
            offending_text: self.offending_text.clone(),
            context: self.context_snippet.clone(),
        }
    }
}

/// Metadata describing an available Harper lint rule (used for per-rule toggles & Settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofRuleInfo {
    pub name: String,
    pub description: String,
    pub default_enabled: bool,
}

/// Immutable snapshot of all Harper diagnostics for a specific document revision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProofReport {
    pub revision: u64,
    pub diagnostics: Vec<ProofDiagnostic>,
    /// Diagnostics produced by Harper on the current text that match the document's
    /// ignored set. Kept separate so they produce no inline underlines and are skipped
    /// by `]s`/`[s`, while remaining inspectable and restorable from the Proof pane.
    pub ignored_diagnostics: Vec<ProofDiagnostic>,
}

impl ProofReport {
    pub fn empty(revision: u64) -> Self {
        Self {
            revision,
            diagnostics: Vec::new(),
            ignored_diagnostics: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    pub fn count_by_severity(&self, severity: DiagnosticSeverity) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == severity)
            .count()
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let mut spelling = 0;
        let mut grammar = 0;
        let mut style = 0;
        for d in &self.diagnostics {
            match d.severity {
                DiagnosticSeverity::Spelling => spelling += 1,
                DiagnosticSeverity::Grammar => grammar += 1,
                DiagnosticSeverity::Style => style += 1,
            }
        }
        (spelling, grammar, style)
    }

    /// Return the index of the next diagnostic strictly after `cursor_byte`,
    /// wrapping around to index `0` when the cursor is at or past the last issue.
    pub fn next_diagnostic_index(&self, cursor_byte: usize) -> Option<usize> {
        if self.diagnostics.is_empty() {
            return None;
        }
        let pos = self
            .diagnostics
            .partition_point(|d| d.byte_range.start <= cursor_byte);
        if pos < self.diagnostics.len() {
            Some(pos)
        } else {
            Some(0)
        }
    }

    /// Return the index of the previous diagnostic strictly before `cursor_byte`,
    /// wrapping around to the last issue when at or before the first issue.
    pub fn prev_diagnostic_index(&self, cursor_byte: usize) -> Option<usize> {
        if self.diagnostics.is_empty() {
            return None;
        }
        let pos = self
            .diagnostics
            .partition_point(|d| d.byte_range.start < cursor_byte);
        if pos > 0 {
            Some(pos - 1)
        } else {
            Some(self.diagnostics.len() - 1)
        }
    }

    /// Return the index of the diagnostic covering `cursor_byte` (or immediately preceding it
    /// when the cursor sits right on `byte_range.end`).
    pub fn diagnostic_at_cursor(&self, cursor_byte: usize) -> Option<usize> {
        if self.diagnostics.is_empty() {
            return None;
        }
        // First check strict containment `start <= cursor < end`.
        if let Some(idx) = self
            .diagnostics
            .iter()
            .position(|d| cursor_byte >= d.byte_range.start && cursor_byte < d.byte_range.end)
        {
            return Some(idx);
        }
        // Fallback: cursor immediately at the end of a non-empty diagnostic span.
        self.diagnostics
            .iter()
            .position(|d| !d.byte_range.is_empty() && cursor_byte == d.byte_range.end)
    }

    /// Return `(index, diagnostic)` pairs whose byte range overlaps `range`.
    ///
    /// Diagnostics are sorted by `byte_range.start`, so this uses binary search
    /// to stay O(log N + k) on 50,000-word documents.
    pub fn diagnostics_overlapping_range(
        &self,
        range: Range<usize>,
    ) -> Vec<(usize, &ProofDiagnostic)> {
        if self.diagnostics.is_empty() || range.is_empty() {
            return Vec::new();
        }
        // Start scanning slightly before `range.start`? Because diagnostics can
        // span multiple words (e.g. a multi-word grammar lint starting earlier on
        // the same line or previous line), find the first diagnostic with `start >= range.end`
        // as an upper bound and scan backward / from the start of overlapping items.
        let end_idx = self
            .diagnostics
            .partition_point(|d| d.byte_range.start < range.end);
        // Diagnostics rarely exceed a few hundred bytes, so we can also binary-search
        // a conservative start bound when `end_idx` is large, or scan backward until
        // we are well before `range.start`. Since diagnostics are non-overlapping
        // (Harper runs `remove_overlaps_map`), `byte_range.end` is strictly monotonic!
        let start_idx =
            self.diagnostics[..end_idx].partition_point(|d| d.byte_range.end <= range.start);
        self.diagnostics[start_idx..end_idx]
            .iter()
            .enumerate()
            .filter_map(|(offset, d)| {
                if d.byte_range.start < range.end && d.byte_range.end > range.start {
                    Some((start_idx + offset, d))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Return diagnostics filtered by an optional severity filter.
    pub fn filtered_indices(&self, severity: Option<DiagnosticSeverity>) -> Vec<usize> {
        self.diagnostics
            .iter()
            .enumerate()
            .filter_map(|(idx, d)| {
                if severity.is_none_or(|sev| d.severity == sev) {
                    Some(idx)
                } else {
                    None
                }
            })
            .collect()
    }

    /// Move any active diagnostic matching `ignored` into `ignored_diagnostics`.
    pub fn retain_not_ignored(&mut self, ignored: &HashSet<IgnoreKey>) {
        if ignored.is_empty() {
            return;
        }
        let mut active = Vec::with_capacity(self.diagnostics.len());
        let mut moved = false;
        for diag in self.diagnostics.drain(..) {
            if ignored.contains(&diag.ignore_key()) {
                self.ignored_diagnostics.push(diag);
                moved = true;
            } else {
                active.push(diag);
            }
        }
        self.diagnostics = active;
        if moved {
            self.ignored_diagnostics
                .sort_by_key(|d| (d.byte_range.start, d.byte_range.end));
        }
    }

    /// Restore any ignored diagnostic matching `key` back into active `diagnostics`.
    /// Returns `true` if at least one diagnostic was restored.
    pub fn unignore(&mut self, key: &IgnoreKey) -> bool {
        let mut still_ignored = Vec::with_capacity(self.ignored_diagnostics.len());
        let mut restored = false;
        for diag in self.ignored_diagnostics.drain(..) {
            if &diag.ignore_key() == key {
                self.diagnostics.push(diag);
                restored = true;
            } else {
                still_ignored.push(diag);
            }
        }
        self.ignored_diagnostics = still_ignored;
        if restored {
            self.diagnostics
                .sort_by_key(|d| (d.byte_range.start, d.byte_range.end));
        }
        restored
    }

    /// Restore all currently-ignored diagnostics back into active `diagnostics`.
    /// Returns `true` if at least one diagnostic was restored.
    pub fn restore_all_ignored(&mut self) -> bool {
        if self.ignored_diagnostics.is_empty() {
            return false;
        }
        self.diagnostics.append(&mut self.ignored_diagnostics);
        self.diagnostics
            .sort_by_key(|d| (d.byte_range.start, d.byte_range.end));
        true
    }

    /// Prune entries from `ignored` that Harper no longer flags on the current document.
    ///
    /// Rules that are currently disabled in `config` are preserved so temporarily
    /// toggling a rule off in Settings never erases saved ignores for that rule.
    /// Returns `true` if any stale ignore key was removed.
    pub fn prune_stale_ignores(
        &self,
        ignored: &mut HashSet<IgnoreKey>,
        config: &ProofingConfig,
    ) -> bool {
        if !config.enabled || ignored.is_empty() {
            return false;
        }
        let active_ignored_keys: HashSet<IgnoreKey> = self
            .ignored_diagnostics
            .iter()
            .map(ProofDiagnostic::ignore_key)
            .collect();
        let before = ignored.len();
        ignored
            .retain(|key| !is_rule_enabled(&key.rule, config) || active_ignored_keys.contains(key));
        ignored.len() != before
    }

    /// Carry ignored diagnostics across buffer edits so their suppression keys follow the text.
    ///
    /// `edits` are the byte edits applied since the last sync and `buffer` holds the document
    /// after them. Ignored instances untouched by the edits keep their position, and their
    /// context snippet is recomputed from `buffer` (without allocating the full document text)
    /// so `ignored` is re-keyed to match. Instances whose own text was edited are dropped.
    pub fn remap_ignored_for_edits(
        &mut self,
        ignored: &mut HashSet<IgnoreKey>,
        buffer: &TextBuffer,
        edits: &[ByteEdit],
    ) -> RemapIgnoredResult {
        let mut report_changed = false;
        for edit in edits {
            let edit_start = edit.byte_offset;
            let edit_end = edit.byte_offset + edit.deleted_len;
            let delta = edit.inserted_len as isize - edit.deleted_len as isize;
            let before_len = self.ignored_diagnostics.len();
            self.ignored_diagnostics.retain_mut(|diag| {
                let range = diag.byte_range.clone();
                let shifts = if edit.deleted_len == 0 {
                    edit_start <= range.start
                } else {
                    edit_end <= range.start
                };
                if shifts {
                    if delta != 0 {
                        diag.byte_range.start = range.start.saturating_add_signed(delta);
                        diag.byte_range.end = range.end.saturating_add_signed(delta);
                        report_changed = true;
                    }
                    true
                } else {
                    edit_start >= range.end
                }
            });
            if self.ignored_diagnostics.len() != before_len {
                report_changed = true;
            }
        }

        let rekey = self.rekey_ignored_from_buffer(ignored, buffer);
        RemapIgnoredResult {
            ignored_keys_changed: rekey.ignored_keys_changed,
            report_changed: report_changed || rekey.report_changed,
        }
    }

    /// Recompute context snippets and line numbers for all cached `ignored_diagnostics` against
    /// `buffer` and re-key `ignored` accordingly. Safe when multiple ignored diagnostics share
    /// the same pre-edit `IgnoreKey`.
    pub fn rekey_ignored_from_buffer(
        &mut self,
        ignored: &mut HashSet<IgnoreKey>,
        buffer: &TextBuffer,
    ) -> RemapIgnoredResult {
        let rope = buffer.rope();
        let before_len = self.ignored_diagnostics.len();
        let mut report_changed = false;
        let mut candidates_to_remove: Vec<IgnoreKey> = Vec::new();
        let mut keys_to_insert: Vec<IgnoreKey> = Vec::new();
        let mut surviving_keys: HashSet<IgnoreKey> = HashSet::new();

        self.ignored_diagnostics.retain_mut(|diag| {
            if !rope_matches_str(rope, &diag.byte_range, &diag.offending_text) {
                return false;
            }
            let old_key = diag.ignore_key();
            let was_ignored = ignored.contains(&old_key);
            let new_snippet = extract_context_snippet_from_rope(
                rope,
                diag.byte_range.clone(),
                IGNORE_CONTEXT_RADIUS_CHARS,
            );
            let new_line = buffer.byte_to_line(diag.byte_range.start);
            if diag.context_snippet != new_snippet || diag.line != new_line {
                diag.context_snippet = new_snippet;
                diag.line = new_line;
                report_changed = true;
            }
            let new_key = diag.ignore_key();
            if was_ignored {
                if old_key != new_key {
                    candidates_to_remove.push(old_key);
                    keys_to_insert.push(new_key.clone());
                }
                surviving_keys.insert(new_key);
            }
            true
        });

        if self.ignored_diagnostics.len() != before_len {
            report_changed = true;
        }

        let mut ignored_keys_changed = false;
        for key in keys_to_insert {
            if ignored.insert(key) {
                ignored_keys_changed = true;
            }
        }
        for old_key in candidates_to_remove {
            if !surviving_keys.contains(&old_key) && ignored.remove(&old_key) {
                ignored_keys_changed = true;
            }
        }

        self.ignored_diagnostics
            .sort_by_key(|d| (d.byte_range.start, d.byte_range.end));

        RemapIgnoredResult {
            ignored_keys_changed,
            report_changed,
        }
    }

    /// Immediately adjust cached diagnostic byte ranges after an in-app edit
    /// (`edit_range` replaced by `replacement_len` bytes, with `line_delta` net newlines)
    /// so sequential suggestion fixes stay accurately aligned before the next
    /// debounced Harper pass finishes.
    pub fn apply_byte_edit(
        &mut self,
        edit_range: Range<usize>,
        replacement_len: usize,
        line_delta: isize,
    ) {
        let old_len = edit_range.end.saturating_sub(edit_range.start);
        let byte_delta = replacement_len as isize - old_len as isize;

        let adjust_vec = |list: &mut Vec<ProofDiagnostic>| {
            list.retain_mut(|diag| {
                // Drop any diagnostic overlapping or touched by the edited span.
                let overlaps = if edit_range.is_empty() {
                    edit_range.start >= diag.byte_range.start
                        && edit_range.start <= diag.byte_range.end
                } else {
                    diag.byte_range.start < edit_range.end && edit_range.start < diag.byte_range.end
                };
                if overlaps {
                    return false;
                }
                if diag.byte_range.start >= edit_range.end {
                    diag.byte_range.start = diag.byte_range.start.saturating_add_signed(byte_delta);
                    diag.byte_range.end = diag.byte_range.end.saturating_add_signed(byte_delta);
                    diag.line = diag.line.saturating_add_signed(line_delta);
                }
                true
            });
        };

        adjust_vec(&mut self.diagnostics);
        adjust_vec(&mut self.ignored_diagnostics);
    }
}

/// Adjust a byte cursor position after replacing `edit_range` with `replacement_len` bytes,
/// preserving the user's writing position when a suggestion is applied elsewhere in the document.
pub fn adjust_cursor_for_edit(
    cursor: usize,
    edit_range: Range<usize>,
    replacement_len: usize,
) -> usize {
    if cursor <= edit_range.start {
        cursor
    } else if cursor >= edit_range.end {
        let old_len = edit_range.end.saturating_sub(edit_range.start);
        cursor
            .saturating_sub(old_len)
            .saturating_add(replacement_len)
    } else {
        edit_range.start.saturating_add(replacement_len)
    }
}

/// Convert CC Writer's configured [`EnglishDialect`] to Harper's [`Dialect`].
pub const fn to_harper_dialect(dialect: EnglishDialect) -> Dialect {
    match dialect {
        EnglishDialect::American => Dialect::American,
        EnglishDialect::British => Dialect::British,
        EnglishDialect::Canadian => Dialect::Canadian,
        EnglishDialect::Australian => Dialect::Australian,
    }
}

/// Load custom dictionary words from a plain-text `dictionary.txt` file
/// (one word per line; blank lines and `#` comment lines are ignored).
/// Returns an empty vector if the file does not exist.
pub fn load_dictionary_words(path: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_dictionary_words(&raw)
}

/// Parse custom dictionary lines from text.
pub fn parse_dictionary_words(raw: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.insert(key) {
            words.push(trimmed.to_string());
        }
    }
    words
}

/// Append a word to a `dictionary.txt` file (creating parent directories if needed).
/// Returns `Ok(true)` if the word was added, or `Ok(false)` if it was empty or already present.
pub fn append_dictionary_word(path: &Path, word: &str) -> io::Result<bool> {
    let cleaned = word.trim();
    if cleaned.is_empty() {
        return Ok(false);
    }
    let mut existing = load_dictionary_words(path);
    if existing.iter().any(|w| w.eq_ignore_ascii_case(cleaned)) {
        return Ok(false);
    }
    existing.push(cleaned.to_string());
    write_dictionary_words(path, &existing)?;
    Ok(true)
}

/// Remove a word from a `dictionary.txt` file (case-insensitive).
/// Returns `Ok(true)` if the word was removed.
pub fn remove_dictionary_word(path: &Path, word: &str) -> io::Result<bool> {
    let cleaned = word.trim();
    if cleaned.is_empty() || !path.exists() {
        return Ok(false);
    }
    let mut existing = load_dictionary_words(path);
    let before = existing.len();
    existing.retain(|w| !w.eq_ignore_ascii_case(cleaned));
    if existing.len() == before {
        return Ok(false);
    }
    write_dictionary_words(path, &existing)?;
    Ok(true)
}

fn write_dictionary_words(path: &Path, words: &[String]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = String::new();
    for w in words {
        out.push_str(w);
        out.push('\n');
    }
    fs::write(path, out)
}

/// Build a merged Harper dictionary combining the curated FST dictionary with
/// global and vault-local custom words.
pub fn build_merged_dictionary(
    global_words: &[String],
    vault_words: &[String],
    dialect: EnglishDialect,
) -> Arc<MergedDictionary> {
    let mut merged = MergedDictionary::new();
    merged.add_dictionary(FstDictionary::curated());

    let mut custom_words: Vec<String> = Vec::with_capacity(global_words.len() + vault_words.len());
    let mut seen = HashSet::new();
    for word in global_words.iter().chain(vault_words.iter()) {
        let trimmed = word.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
            custom_words.push(trimmed.to_string());
        }
    }

    if !custom_words.is_empty() {
        let harper_dialect = to_harper_dialect(dialect);
        let mut user_dict = MutableDictionary::new();
        let meta = DictWordMetadata {
            dialects: DialectFlags::from_dialect(harper_dialect),
            ..Default::default()
        };
        let entries: Vec<(Vec<char>, DictWordMetadata)> = custom_words
            .into_iter()
            .map(|w| (w.chars().collect(), meta.clone()))
            .collect();
        user_dict.extend_words(entries);
        merged.add_dictionary(Arc::new(user_dict));
    }

    Arc::new(merged)
}

static HARPER_RULES_CACHE: OnceLock<Vec<ProofRuleInfo>> = OnceLock::new();

/// Return the cached Harper rule catalog immediately if it has already been initialized.
pub fn try_cached_harper_rules() -> Option<&'static [ProofRuleInfo]> {
    HARPER_RULES_CACHE.get().map(Vec::as_slice)
}

/// Return the cached, sorted catalog of all curated Harper rules and their descriptions.
/// Computed at most once per process so UI views never stall initializing Harper's FST dictionary.
pub fn cached_harper_rules() -> &'static [ProofRuleInfo] {
    HARPER_RULES_CACHE.get_or_init(|| {
        let group = LintGroup::new_curated(FstDictionary::curated(), Dialect::American);
        let descriptions = group.all_descriptions();
        let default_cfg = FlatConfig::new_curated();
        let mut rules: Vec<ProofRuleInfo> = group
            .iter_keys()
            .map(|name| ProofRuleInfo {
                name: name.to_string(),
                description: descriptions.get(name).copied().unwrap_or("").to_string(),
                default_enabled: default_cfg.is_rule_enabled(name),
            })
            .collect();
        rules.sort_by(|a, b| a.name.cmp(&b.name));
        rules
    })
}

/// Return whether `rule` is enabled under `config`.
fn is_rule_enabled(rule: &str, config: &ProofingConfig) -> bool {
    if config.disabled_rules.iter().any(|r| r == rule) {
        return false;
    }
    if config.enabled_rules.iter().any(|r| r == rule) {
        return true;
    }
    if let Some(rules) = try_cached_harper_rules()
        && let Ok(idx) = rules.binary_search_by(|r| r.name.as_str().cmp(rule))
    {
        return rules[idx].default_enabled;
    }
    true
}

/// Return the sorted catalog of all curated Harper rules and their descriptions.
pub fn available_harper_rules() -> Vec<ProofRuleInfo> {
    cached_harper_rules().to_vec()
}

/// Parameters required to run a headless Harper proofing pass on a document snapshot.
#[derive(Debug, Clone)]
pub struct ProofRequest {
    pub text: String,
    pub revision: u64,
    pub config: ProofingConfig,
    pub global_dictionary: Vec<String>,
    pub vault_dictionary: Vec<String>,
    pub ignored: HashSet<IgnoreKey>,
}

/// Run Harper proofing on `request`, stripping leading YAML frontmatter before linting
/// and mapping all diagnostic spans back to exact UTF-8 byte offsets in `request.text`.
///
/// If `latest_generation` is provided and no longer equals `expected_generation`,
/// returns `None` early so stale background work is discarded promptly.
pub fn analyze_document(
    request: &ProofRequest,
    latest_generation: Option<(&AtomicU64, u64)>,
) -> Option<ProofReport> {
    if !request.config.enabled {
        return Some(ProofReport::empty(request.revision));
    }

    if is_cancelled(latest_generation) {
        return None;
    }

    let full_text = request.text.as_str();
    let body_byte_offset = scan_frontmatter(full_text)
        .map(|fm| fm.content_start_offset)
        .unwrap_or(0)
        .min(full_text.len());
    let body = &full_text[body_byte_offset..];

    if body.trim().is_empty() {
        return Some(ProofReport::empty(request.revision));
    }

    let harper_dialect = to_harper_dialect(request.config.dialect);
    let dictionary = build_merged_dictionary(
        &request.global_dictionary,
        &request.vault_dictionary,
        request.config.dialect,
    );

    if is_cancelled(latest_generation) {
        return None;
    }

    let mut lint_group = build_lint_group(dictionary.clone(), harper_dialect, &request.config);
    let line_starts = build_line_starts(full_text);

    // For large documents (> 24 KB), split at top-level blank-line boundaries outside
    // fenced code blocks so a newer keystroke cancels stale background work promptly
    // (~30ms chunk cadence) instead of burning CPU/battery across a 50,000-word manuscript.
    const CHUNK_THRESHOLD_BYTES: usize = 24 * 1024;
    const TARGET_CHUNK_BYTES: usize = 12 * 1024;

    let chunks: Vec<Range<usize>> = if body.len() > CHUNK_THRESHOLD_BYTES {
        split_markdown_chunks(body, TARGET_CHUNK_BYTES)
    } else {
        std::iter::once(0..body.len()).collect()
    };

    let mut diagnostics = Vec::new();
    let mut ignored_diagnostics = Vec::new();
    for chunk_range in chunks {
        if is_cancelled(latest_generation) {
            return None;
        }
        let chunk_str = &body[chunk_range.clone()];
        if chunk_str.trim().is_empty() {
            continue;
        }
        let chunk_abs_offset = body_byte_offset + chunk_range.start;
        let document = Document::new_markdown_default(chunk_str, &*dictionary);

        if is_cancelled(latest_generation) {
            return None;
        }

        let mut lint_map: BTreeMap<String, Vec<Lint>> = lint_group.organized_lints(&document);
        remove_overlaps_map(&mut lint_map);

        if is_cancelled(latest_generation) {
            return None;
        }

        let char_to_byte = build_char_to_byte_table(chunk_str);
        let char_count = char_to_byte.len().saturating_sub(1);

        for (rule_name, lints) in lint_map {
            for lint in lints {
                let start_char = lint.span.start.min(char_count);
                let end_char = lint.span.end.min(char_count).max(start_char);
                let start_byte = chunk_abs_offset + char_to_byte[start_char];
                let end_byte = chunk_abs_offset + char_to_byte[end_char];

                if start_byte > full_text.len()
                    || end_byte > full_text.len()
                    || !full_text.is_char_boundary(start_byte)
                    || !full_text.is_char_boundary(end_byte)
                {
                    continue;
                }

                let offending_text = full_text[start_byte..end_byte].to_string();
                let context_snippet = extract_context_snippet(
                    full_text,
                    start_byte..end_byte,
                    IGNORE_CONTEXT_RADIUS_CHARS,
                );
                let line = byte_to_line_index(&line_starts, start_byte);
                let severity = DiagnosticSeverity::from_lint_kind(lint.lint_kind);
                let can_add_to_dictionary =
                    is_dictionary_candidate(lint.lint_kind, &offending_text);
                let suggestions: Vec<ProofSuggestion> = lint
                    .suggestions
                    .iter()
                    .map(ProofSuggestion::from_harper)
                    .collect();

                let diag = ProofDiagnostic {
                    byte_range: start_byte..end_byte,
                    line,
                    severity,
                    kind_label: lint.lint_kind.to_string(),
                    rule: rule_name.clone(),
                    message: lint.message,
                    offending_text,
                    context_snippet,
                    suggestions,
                    can_add_to_dictionary,
                };

                if request.ignored.contains(&diag.ignore_key()) {
                    ignored_diagnostics.push(diag);
                } else {
                    diagnostics.push(diag);
                }
            }
        }
    }

    diagnostics.sort_by_key(|d| (d.byte_range.start, d.byte_range.end));
    ignored_diagnostics.sort_by_key(|d| (d.byte_range.start, d.byte_range.end));

    Some(ProofReport {
        revision: request.revision,
        diagnostics,
        ignored_diagnostics,
    })
}

/// Split a large Markdown body into UTF-8 byte ranges near `target_bytes` at blank-line
/// boundaries that lie outside fenced code blocks (` ``` ` / `~~~`).
fn split_markdown_chunks(body: &str, target_bytes: usize) -> Vec<Range<usize>> {
    let mut chunks = Vec::new();
    let mut chunk_start = 0usize;
    let mut offset = 0usize;
    let mut in_fence: Option<char> = None;

    for line in body.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(fence_ch) = in_fence {
            if trimmed.starts_with(fence_ch)
                && trimmed.chars().take_while(|&c| c == fence_ch).count() >= 3
            {
                in_fence = None;
            }
        } else if trimmed.starts_with("```") {
            in_fence = Some('`');
        } else if trimmed.starts_with("~~~") {
            in_fence = Some('~');
        }

        let line_end = offset + line.len();
        let is_blank = line.trim().is_empty();
        if is_blank && in_fence.is_none() && (line_end - chunk_start) >= target_bytes {
            chunks.push(chunk_start..line_end);
            chunk_start = line_end;
        }
        offset = line_end;
    }

    if chunk_start < body.len() {
        chunks.push(chunk_start..body.len());
    }
    chunks
}

fn build_lint_group(
    dictionary: Arc<impl Dictionary + 'static>,
    dialect: Dialect,
    config: &ProofingConfig,
) -> LintGroup {
    let mut flat = FlatConfig::new_curated();
    for rule in &config.enabled_rules {
        flat.set_rule_enabled(rule.as_str(), true);
    }
    for rule in &config.disabled_rules {
        flat.set_rule_enabled(rule.as_str(), false);
    }
    LintGroup::new_curated(dictionary, dialect).with_lint_config(flat)
}

fn is_cancelled(latest_generation: Option<(&AtomicU64, u64)>) -> bool {
    latest_generation.is_some_and(|(atomic, expected)| atomic.load(Ordering::Relaxed) != expected)
}

fn build_char_to_byte_table(text: &str) -> Vec<usize> {
    let mut table = Vec::with_capacity(text.len() + 1);
    for (byte_idx, _) in text.char_indices() {
        table.push(byte_idx);
    }
    table.push(text.len());
    table
}

fn build_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn byte_to_line_index(line_starts: &[usize], byte_offset: usize) -> usize {
    line_starts
        .partition_point(|&start| start <= byte_offset)
        .saturating_sub(1)
}

/// Characters of surrounding text captured on each side of a diagnostic for its ignore key.
const IGNORE_CONTEXT_RADIUS_CHARS: usize = 20;

/// Outcome of remapping ignored diagnostics across buffer edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RemapIgnoredResult {
    /// `true` if the persisted `ignored` key set changed and should be saved.
    pub ignored_keys_changed: bool,
    /// `true` if `ProofReport::ignored_diagnostics` changed (positions, lines, snippets, or count).
    pub report_changed: bool,
}

fn rope_matches_str(rope: &ropey::Rope, range: &Range<usize>, expected: &str) -> bool {
    if range.end > rope.len_bytes() || range.end.saturating_sub(range.start) != expected.len() {
        return false;
    }
    rope.get_byte_slice(range.clone())
        .is_some_and(|slice| slice == expected)
}

fn extract_context_snippet_from_rope(
    rope: &ropey::Rope,
    range: Range<usize>,
    radius_chars: usize,
) -> String {
    let start_char = rope.byte_to_char(range.start);
    let end_char = rope.byte_to_char(range.end);
    let prefix_start = start_char.saturating_sub(radius_chars);
    let suffix_end = (end_char + radius_chars).min(rope.len_chars());
    format!(
        "{}|{}|{}",
        rope.slice(prefix_start..start_char),
        rope.slice(start_char..end_char),
        rope.slice(end_char..suffix_end),
    )
}

fn extract_context_snippet(text: &str, range: Range<usize>, radius_chars: usize) -> String {
    let before = &text[..range.start];
    let after = &text[range.end..];

    let prefix_start = before
        .char_indices()
        .rev()
        .nth(radius_chars.saturating_sub(1))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let suffix_end = after
        .char_indices()
        .nth(radius_chars)
        .map(|(i, _)| i)
        .unwrap_or(after.len());

    format!(
        "{}|{}|{}",
        &before[prefix_start..],
        &text[range.start..range.end],
        &after[..suffix_end]
    )
}

fn is_dictionary_candidate(kind: LintKind, offending_text: &str) -> bool {
    if !matches!(kind, LintKind::Spelling | LintKind::Typo) {
        return false;
    }
    let trimmed = offending_text.trim();
    !trimmed.is_empty()
        && !trimmed.chars().any(char::is_whitespace)
        && trimmed.chars().any(char::is_alphabetic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::generate_synthetic_markdown;
    use std::time::Instant;

    fn default_request(text: &str) -> ProofRequest {
        ProofRequest {
            text: text.to_string(),
            revision: 1,
            config: ProofingConfig::default(),
            global_dictionary: Vec::new(),
            vault_dictionary: Vec::new(),
            ignored: HashSet::new(),
        }
    }

    #[test]
    fn detects_spelling_and_grammar_with_exact_byte_ranges() {
        let text = "This is a simpl test with an apple and a orange.";
        let report = analyze_document(&default_request(text), None).unwrap();
        assert!(!report.is_empty(), "expected Harper diagnostics");

        let simpl = report
            .diagnostics
            .iter()
            .find(|d| d.offending_text == "simpl")
            .expect("expected spelling lint on 'simpl'");
        assert_eq!(simpl.severity, DiagnosticSeverity::Spelling);
        assert_eq!(&text[simpl.byte_range.clone()], "simpl");
        assert!(simpl.can_add_to_dictionary);
        assert!(!simpl.suggestions.is_empty());
    }

    #[test]
    fn excludes_yaml_frontmatter_and_maps_unicode_byte_offsets_accurately() {
        let text = "---\n\
title: Teh Mispelled Frontmatter\n\
author: Café — résumé\n\
---\n\n\
Café — “quoted” text has a mispeled word here.\n";

        let fm = scan_frontmatter(text).expect("frontmatter detected");
        let report = analyze_document(&default_request(text), None).unwrap();

        // Zero diagnostics may fall inside frontmatter.
        for diag in &report.diagnostics {
            assert!(
                diag.byte_range.start >= fm.content_start_offset,
                "diagnostic leaked into frontmatter: {diag:?}"
            );
            assert_eq!(
                &text[diag.byte_range.clone()],
                diag.offending_text,
                "UTF-8 byte offset mismatch"
            );
        }

        let mispeled = report
            .diagnostics
            .iter()
            .find(|d| d.offending_text == "mispeled")
            .expect("expected spelling lint on 'mispeled'");
        let expected_start = text.find("mispeled").unwrap();
        assert_eq!(
            mispeled.byte_range,
            expected_start..(expected_start + "mispeled".len())
        );
        assert_eq!(mispeled.line, 5);
    }

    #[test]
    fn global_and_vault_custom_dictionaries_suppress_spelling_lints() {
        let text = "We built CcwEngine and VaultSyncer for writing.";

        let base = analyze_document(&default_request(text), None).unwrap();
        assert!(
            base.diagnostics
                .iter()
                .any(|d| d.offending_text == "CcwEngine")
        );
        assert!(
            base.diagnostics
                .iter()
                .any(|d| d.offending_text == "VaultSyncer")
        );

        let mut req = default_request(text);
        req.global_dictionary = vec!["CcwEngine".to_string()];
        req.vault_dictionary = vec!["VaultSyncer".to_string()];

        let merged = analyze_document(&req, None).unwrap();
        assert!(
            !merged
                .diagnostics
                .iter()
                .any(|d| d.offending_text == "CcwEngine")
        );
        assert!(
            !merged
                .diagnostics
                .iter()
                .any(|d| d.offending_text == "VaultSyncer")
        );
    }

    #[test]
    fn dialect_and_rule_toggles_are_respected() {
        let british_text = "The colour of the neighbourhood was lovely.";

        let mut us_req = default_request(british_text);
        us_req.config.dialect = EnglishDialect::American;
        let us_report = analyze_document(&us_req, None).unwrap();
        assert!(
            us_report
                .diagnostics
                .iter()
                .any(|d| d.offending_text == "colour")
        );

        let mut uk_req = default_request(british_text);
        uk_req.config.dialect = EnglishDialect::British;
        let uk_report = analyze_document(&uk_req, None).unwrap();
        assert!(
            !uk_report
                .diagnostics
                .iter()
                .any(|d| d.offending_text == "colour")
        );

        // Disabling SpellCheck suppresses spelling diagnostics.
        let mut disabled_req = default_request("This has a mispeled word.");
        disabled_req
            .config
            .disabled_rules
            .push("SpellCheck".to_string());
        let disabled_report = analyze_document(&disabled_req, None).unwrap();
        assert!(
            !disabled_report
                .diagnostics
                .iter()
                .any(|d| d.offending_text == "mispeled")
        );
    }

    #[test]
    fn ignore_once_and_navigation_helpers() {
        let text = "First mispeled word. Second mispeled word.";
        let report = analyze_document(&default_request(text), None).unwrap();
        let spelling: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.offending_text == "mispeled")
            .collect();
        assert_eq!(spelling.len(), 2);

        // Next / prev wrap around cleanly.
        assert_eq!(report.next_diagnostic_index(0), Some(0));
        let first_start = report.diagnostics[0].byte_range.start;
        assert_eq!(report.next_diagnostic_index(first_start), Some(1));
        let last_start = report.diagnostics.last().unwrap().byte_range.start;
        assert_eq!(report.next_diagnostic_index(last_start), Some(0));
        assert_eq!(report.prev_diagnostic_index(0), Some(report.len() - 1));
        assert_eq!(report.diagnostic_at_cursor(first_start + 2), Some(0));

        // Ignoring only the first occurrence keeps the second occurrence.
        let mut req = default_request(text);
        req.ignored.insert(spelling[0].ignore_key());
        let filtered = analyze_document(&req, None).unwrap();
        let remaining: Vec<_> = filtered
            .diagnostics
            .iter()
            .filter(|d| d.offending_text == "mispeled")
            .collect();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].byte_range, spelling[1].byte_range);
    }

    #[test]
    fn dictionary_file_round_trip() {
        let dir = std::env::temp_dir().join(format!("ccw_dict_test_{}", uuid::Uuid::new_v4()));
        let path = dir.join("dictionary.txt");

        assert!(load_dictionary_words(&path).is_empty());
        assert!(append_dictionary_word(&path, "CcwCore").unwrap());
        assert!(!append_dictionary_word(&path, "ccwcore").unwrap()); // case-insensitive dedup
        assert!(append_dictionary_word(&path, "GPUI").unwrap());

        let words = load_dictionary_words(&path);
        assert_eq!(words, vec!["CcwCore".to_string(), "GPUI".to_string()]);

        assert!(remove_dictionary_word(&path, "gpui").unwrap());
        assert_eq!(load_dictionary_words(&path), vec!["CcwCore".to_string()]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancellation_token_aborts_stale_job() {
        let generation = AtomicU64::new(2);
        let req = default_request("This has a mispeled word.");
        assert!(analyze_document(&req, Some((&generation, 1))).is_none());
        assert!(analyze_document(&req, Some((&generation, 2))).is_some());
    }

    #[test]
    fn live_byte_edit_adjustment_shifts_downstream_diagnostics() {
        let mut report = ProofReport {
            revision: 1,
            diagnostics: vec![
                ProofDiagnostic {
                    byte_range: 5..10,
                    line: 0,
                    severity: DiagnosticSeverity::Spelling,
                    kind_label: "Spelling".into(),
                    rule: "SpellCheck".into(),
                    message: "err1".into(),
                    offending_text: "aaaaa".into(),
                    context_snippet: "1".into(),
                    suggestions: vec![],
                    can_add_to_dictionary: true,
                },
                ProofDiagnostic {
                    byte_range: 20..25,
                    line: 1,
                    severity: DiagnosticSeverity::Grammar,
                    kind_label: "Grammar".into(),
                    rule: "Rule2".into(),
                    message: "err2".into(),
                    offending_text: "bbbbb".into(),
                    context_snippet: "2".into(),
                    suggestions: vec![],
                    can_add_to_dictionary: false,
                },
            ],
            ignored_diagnostics: Vec::new(),
        };

        // Replace 5..10 (len 5) with 8 bytes -> first diagnostic removed, second shifts by +3.
        report.apply_byte_edit(5..10, 8, 0);
        assert_eq!(report.diagnostics.len(), 1);
        assert_eq!(report.diagnostics[0].byte_range, 23..28);
        assert_eq!(report.diagnostics[0].line, 1);
    }

    #[test]
    fn diagnostics_overlapping_range_and_cursor_adjustment() {
        let report = ProofReport {
            revision: 1,
            diagnostics: vec![
                ProofDiagnostic {
                    byte_range: 2..7,
                    line: 0,
                    severity: DiagnosticSeverity::Spelling,
                    kind_label: "Spelling".into(),
                    rule: "SpellCheck".into(),
                    message: "err1".into(),
                    offending_text: "aaaaa".into(),
                    context_snippet: "1".into(),
                    suggestions: vec![],
                    can_add_to_dictionary: true,
                },
                ProofDiagnostic {
                    byte_range: 12..18,
                    line: 0,
                    severity: DiagnosticSeverity::Grammar,
                    kind_label: "Grammar".into(),
                    rule: "Rule2".into(),
                    message: "err2".into(),
                    offending_text: "bbbbbb".into(),
                    context_snippet: "2".into(),
                    suggestions: vec![],
                    can_add_to_dictionary: false,
                },
                ProofDiagnostic {
                    byte_range: 30..35,
                    line: 1,
                    severity: DiagnosticSeverity::Style,
                    kind_label: "Style".into(),
                    rule: "Rule3".into(),
                    message: "err3".into(),
                    offending_text: "ccccc".into(),
                    context_snippet: "3".into(),
                    suggestions: vec![],
                    can_add_to_dictionary: false,
                },
            ],
            ignored_diagnostics: Vec::new(),
        };

        let line0: Vec<usize> = report
            .diagnostics_overlapping_range(0..20)
            .into_iter()
            .map(|(idx, _)| idx)
            .collect();
        assert_eq!(line0, vec![0, 1]);

        let line1: Vec<usize> = report
            .diagnostics_overlapping_range(21..40)
            .into_iter()
            .map(|(idx, _)| idx)
            .collect();
        assert_eq!(line1, vec![2]);

        assert!(report.diagnostics_overlapping_range(7..12).is_empty());

        // Cursor before edit stays unchanged.
        assert_eq!(adjust_cursor_for_edit(4, 10..15, 8), 4);
        assert_eq!(adjust_cursor_for_edit(10, 10..15, 8), 10);
        // Cursor inside edit moves to end of replacement.
        assert_eq!(adjust_cursor_for_edit(12, 10..15, 8), 18);
        // Cursor after edit shifts by delta (+3 / -2).
        assert_eq!(adjust_cursor_for_edit(20, 10..15, 8), 23);
        assert_eq!(adjust_cursor_for_edit(20, 10..15, 3), 18);
    }

    #[test]
    fn rule_catalog_is_populated_and_sorted() {
        let rules = available_harper_rules();
        assert!(!rules.is_empty());
        assert!(rules.iter().any(|r| r.name == "SpellCheck"));
        assert!(rules.windows(2).all(|w| w[0].name <= w[1].name));
    }

    #[test]
    fn fifty_thousand_word_proofing_completes_cleanly() {
        let text = generate_synthetic_markdown(50_000);
        let req = default_request(&text);
        let start = Instant::now();
        let report = analyze_document(&req, None).unwrap();
        let elapsed = start.elapsed();
        eprintln!(
            "Harper 50k-word lint: {} diagnostics in {:?}",
            report.len(),
            elapsed
        );
        // Verify all returned spans are valid UTF-8 boundaries inside `text`.
        for d in &report.diagnostics {
            assert!(d.byte_range.end <= text.len());
            assert!(text.is_char_boundary(d.byte_range.start));
            assert!(text.is_char_boundary(d.byte_range.end));
        }
    }

    #[test]
    fn ignored_suggestions_stay_suppressed_after_nearby_edits() {
        let text = "The blorptastic fox saw another blorptastic wolf.";
        let mut req = default_request(text);
        let initial = analyze_document(&req, None).unwrap();
        let first_key = initial
            .diagnostics
            .iter()
            .find(|d| d.offending_text == "blorptastic")
            .unwrap()
            .ignore_key();
        req.ignored.insert(first_key.clone());
        let mut report = analyze_document(&req, None).unwrap();
        assert_eq!(report.ignored_diagnostics.len(), 1);

        // Insert "very " before the ignored word: its context snippet changes.
        let edited = "The very blorptastic fox saw another blorptastic wolf.";
        let edited_buf = TextBuffer::from_str(edited);
        let edit = crate::buffer::ByteEdit {
            revision: 2,
            byte_offset: 4,
            deleted_len: 0,
            inserted_len: 5,
        };
        let mut ignored = req.ignored.clone();
        let res = report.remap_ignored_for_edits(&mut ignored, &edited_buf, &[edit]);
        assert!(res.ignored_keys_changed);
        assert!(res.report_changed);
        assert!(!ignored.contains(&first_key));
        assert_eq!(report.ignored_diagnostics.len(), 1);
        assert_eq!(report.ignored_diagnostics[0].byte_range, 9..20);

        // Re-running Harper on the edited text keeps the instance suppressed and the key alive.
        req.text = edited.to_string();
        req.ignored = ignored.clone();
        let rerun = analyze_document(&req, None).unwrap();
        assert_eq!(rerun.ignored_diagnostics.len(), 1);
        assert_eq!(rerun.diagnostics.len(), 1);
        assert!(!rerun.prune_stale_ignores(&mut ignored, &req.config));
        assert!(ignored.contains(&rerun.ignored_diagnostics[0].ignore_key()));

        // Editing the ignored word itself drops the instance (its text no longer matches).
        let mut ignored2 = req.ignored.clone();
        let edit2 = crate::buffer::ByteEdit {
            revision: 3,
            byte_offset: 9,
            deleted_len: 1,
            inserted_len: 1,
        };
        let changed_buf =
            TextBuffer::from_str("The very Xlorptastic fox saw another blorptastic wolf.");
        let res2 = report.remap_ignored_for_edits(&mut ignored2, &changed_buf, &[edit2]);
        assert!(!res2.ignored_keys_changed);
        assert!(res2.report_changed);
        assert!(report.ignored_diagnostics.is_empty());
    }

    #[test]
    fn duplicate_ignore_keys_stay_suppressed_when_one_or_both_contexts_change() {
        // Two identical sentences with >20 identical chars on each side share one IgnoreKey.
        let sentence = "Some long matching prefix before blorptastic and a long matching suffix.";
        let text = format!("{sentence}\n\n{sentence}\n");
        let mut req = default_request(&text);
        let initial = analyze_document(&req, None).unwrap();
        let shared_key = initial
            .diagnostics
            .iter()
            .find(|d| d.offending_text == "blorptastic")
            .unwrap()
            .ignore_key();
        req.ignored.insert(shared_key.clone());
        let mut report = analyze_document(&req, None).unwrap();
        assert_eq!(report.ignored_diagnostics.len(), 2);

        // Edit near the first occurrence only: both the old key (second) and new key (first) stay.
        let first_before = text.find("before").unwrap();
        let mut buf = TextBuffer::from_str(&text);
        buf.replace_range(first_before..(first_before + 6), "around");
        let edits = buf.byte_edits_since(0).unwrap();
        let mut ignored = req.ignored.clone();
        let res = report.remap_ignored_for_edits(&mut ignored, &buf, &edits);
        assert!(res.ignored_keys_changed);
        assert_eq!(ignored.len(), 2);
        assert!(ignored.contains(&shared_key));

        // Now edit near both occurrences differently from a fresh shared state: both re-key cleanly.
        let mut report2 = analyze_document(&req, None).unwrap();
        let mut buf2 = TextBuffer::from_str(&text);
        let second_before = text.rfind("before").unwrap();
        buf2.replace_range(second_before..(second_before + 6), "behind");
        buf2.replace_range(first_before..(first_before + 6), "around");
        let edits2 = buf2.byte_edits_since(0).unwrap();
        let mut ignored2 = req.ignored.clone();
        let res2 = report2.remap_ignored_for_edits(&mut ignored2, &buf2, &edits2);
        assert!(res2.ignored_keys_changed);
        assert_eq!(ignored2.len(), 2);
        assert!(!ignored2.contains(&shared_key));
    }

    #[test]
    fn ignored_diagnostics_are_tracked_restorable_and_pruned_when_stale() {
        let text = "The blorptastic fox saw another blorptastic wolf.";
        let mut req = default_request(text);
        let initial = analyze_document(&req, None).unwrap();
        let spelling: Vec<_> = initial
            .diagnostics
            .iter()
            .filter(|d| d.offending_text == "blorptastic")
            .collect();
        assert_eq!(spelling.len(), 2);

        let first_key = spelling[0].ignore_key();
        req.ignored.insert(first_key.clone());

        // Re-running Harper separates the ignored instance into `ignored_diagnostics`.
        let mut report = analyze_document(&req, None).unwrap();
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|d| d.offending_text == "blorptastic")
                .count(),
            1
        );
        assert_eq!(report.ignored_diagnostics.len(), 1);
        assert_eq!(report.ignored_diagnostics[0].ignore_key(), first_key);

        // Unignoring restores it directly back into active diagnostics.
        assert!(report.unignore(&first_key));
        assert!(report.ignored_diagnostics.is_empty());
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|d| d.offending_text == "blorptastic")
                .count(),
            2
        );

        // Moving via `retain_not_ignored` and restoring all works in-memory.
        report.retain_not_ignored(&req.ignored);
        assert_eq!(report.ignored_diagnostics.len(), 1);
        assert!(report.restore_all_ignored());
        assert!(report.ignored_diagnostics.is_empty());

        // Stale ignores (text changed so Harper no longer flags them) are pruned,
        // while ignores for currently disabled rules are preserved.
        let stale_key = IgnoreKey {
            rule: "SpellCheck".to_string(),
            offending_text: "nonexistenttypo".to_string(),
            context: "old sentence".to_string(),
        };
        let disabled_rule_key = IgnoreKey {
            rule: "RepeatedWords".to_string(),
            offending_text: "very very".to_string(),
            context: "very very quiet".to_string(),
        };
        let mut ignored_set = HashSet::new();
        ignored_set.insert(first_key.clone());
        ignored_set.insert(stale_key.clone());
        ignored_set.insert(disabled_rule_key.clone());

        let mut cfg = ProofingConfig::default();
        cfg.disabled_rules.push("RepeatedWords".to_string());
        req.config = cfg.clone();
        req.ignored = ignored_set.clone();

        let report_with_prune = analyze_document(&req, None).unwrap();
        assert!(report_with_prune.prune_stale_ignores(&mut ignored_set, &cfg));
        assert!(ignored_set.contains(&first_key));
        assert!(!ignored_set.contains(&stale_key));
        assert!(ignored_set.contains(&disabled_rule_key));
    }
}
