//! Fast fuzzy file matcher for the Quick-Switcher (`Cmd+P` / `:find`)
//! powered by `nucleo-matcher`.

use crate::vault::tree::NoteEntry;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::path::PathBuf;

/// A scored fuzzy match over a vault note path, including matched character indices
/// (UTF-32 / char indices into `rel_path`) for highlighting in the modal UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyFileMatch {
    pub rel_path: String,
    pub display_name: String,
    pub abs_path: PathBuf,
    pub score: u32,
    pub match_indices: Vec<u32>,
}

/// Reusable `nucleo-matcher` wrapper configured specifically for file paths.
pub struct FuzzyFileFinder {
    matcher: Matcher,
    utf32_buf: Vec<char>,
}

impl Default for FuzzyFileFinder {
    fn default() -> Self {
        Self::new()
    }
}

impl FuzzyFileFinder {
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            utf32_buf: Vec::with_capacity(256),
        }
    }

    /// Match `query` against `notes` and return matches ordered by descending score.
    ///
    /// When `query` is empty/whitespace, all notes are returned in their existing order.
    pub fn search(&mut self, notes: &[NoteEntry], query: &str) -> Vec<FuzzyFileMatch> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return notes
                .iter()
                .map(|note| FuzzyFileMatch {
                    rel_path: note.rel_path.clone(),
                    display_name: note.display_name.clone(),
                    abs_path: note.abs_path.clone(),
                    score: 0,
                    match_indices: Vec::new(),
                })
                .collect();
        }

        let pattern = Pattern::parse(trimmed, CaseMatching::Smart, Normalization::Smart);
        let mut results = Vec::new();
        let mut indices = Vec::new();

        for note in notes {
            self.utf32_buf.clear();
            indices.clear();
            let haystack = Utf32Str::new(&note.rel_path, &mut self.utf32_buf);
            if let Some(score) = pattern.indices(haystack, &mut self.matcher, &mut indices) {
                indices.sort_unstable();
                indices.dedup();
                results.push(FuzzyFileMatch {
                    rel_path: note.rel_path.clone(),
                    display_name: note.display_name.clone(),
                    abs_path: note.abs_path.clone(),
                    score,
                    match_indices: indices.clone(),
                });
            }
        }

        results.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.rel_path.len().cmp(&b.rel_path.len()))
                .then_with(|| {
                    a.rel_path
                        .to_ascii_lowercase()
                        .cmp(&b.rel_path.to_ascii_lowercase())
                })
        });

        results
    }
}
