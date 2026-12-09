//! Asynchronous writing statistics, readability metrics, and word frequency analysis.
//!
//! Pure Rust with zero GPUI dependency. Excludes leading YAML frontmatter and
//! strips Markdown syntax markers/link URLs before computing counts, Flesch
//! Reading Ease, Flesch-Kincaid Grade Level, reading time, and word frequencies.

use crate::markdown::scan_frontmatter;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::collections::HashMap;

/// Maximum number of top repeated words retained in [`DocumentStats`].
pub const MAX_FREQUENCY_ENTRIES: usize = 50;

/// Single entry in the word frequency table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordFrequency {
    pub word: String,
    pub count: usize,
}

/// Complete writing statistics snapshot for a document revision.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DocumentStats {
    pub revision: u64,
    pub words: usize,
    pub chars_with_spaces: usize,
    pub chars_without_spaces: usize,
    pub sentences: usize,
    pub paragraphs: usize,
    pub syllables: usize,
    pub avg_sentence_length: f64,
    pub reading_wpm: u32,
    pub reading_time_seconds: u64,
    pub flesch_reading_ease: Option<f64>,
    pub flesch_kincaid_grade: Option<f64>,
    /// Top repeated words including all words.
    pub word_frequencies_all: Vec<WordFrequency>,
    /// Top repeated words excluding common English stop words.
    pub word_frequencies_no_stop: Vec<WordFrequency>,
}

impl DocumentStats {
    /// Return the word frequency slice for the requested stop-word filter mode.
    pub fn top_words(&self, exclude_stop_words: bool) -> &[WordFrequency] {
        if exclude_stop_words {
            &self.word_frequencies_no_stop
        } else {
            &self.word_frequencies_all
        }
    }

    /// Human-readable reading time (e.g. `"0 sec"`, `"< 1 min"`, `"4 min"`, `"1 hr 12 min"`).
    pub fn reading_time_display(&self) -> String {
        if self.words == 0 {
            return "0 min".to_string();
        }
        let secs = self.reading_time_seconds;
        if secs < 60 {
            return format!("{secs} sec");
        }
        let total_mins = (secs + 30) / 60;
        if total_mins < 60 {
            format!("{total_mins} min")
        } else {
            let hours = total_mins / 60;
            let mins = total_mins % 60;
            if mins == 0 {
                format!("{hours} hr")
            } else {
                format!("{hours} hr {mins} min")
            }
        }
    }

    /// Standard qualitative band for [`Self::flesch_reading_ease`].
    pub fn readability_band(&self) -> &'static str {
        let Some(score) = self.flesch_reading_ease else {
            return "—";
        };
        if score >= 90.0 {
            "Very Easy"
        } else if score >= 80.0 {
            "Easy"
        } else if score >= 70.0 {
            "Fairly Easy"
        } else if score >= 60.0 {
            "Standard"
        } else if score >= 50.0 {
            "Fairly Difficult"
        } else if score >= 30.0 {
            "Difficult"
        } else {
            "Very Difficult"
        }
    }
}

/// Compute all writing statistics for `full_text` (excluding leading YAML frontmatter).
pub fn compute_stats(full_text: &str, revision: u64, reading_wpm: u32) -> DocumentStats {
    let wpm = reading_wpm.max(1);
    let body_start = scan_frontmatter(full_text)
        .map(|fm| fm.content_start_offset)
        .unwrap_or(0)
        .min(full_text.len());
    let body = &full_text[body_start..];

    if body.trim().is_empty() {
        return DocumentStats {
            revision,
            reading_wpm: wpm,
            ..DocumentStats::default()
        };
    }

    let blocks = extract_markdown_blocks(body);

    let mut words = 0usize;
    let mut chars_with_spaces = 0usize;
    let mut chars_without_spaces = 0usize;
    let mut sentences = 0usize;
    let mut paragraphs = 0usize;
    let mut syllables = 0usize;
    let mut freq_map: HashMap<String, usize> = HashMap::with_capacity(512);
    let mut norm_scratch = String::with_capacity(32);
    let mut block_chars_buf: Vec<char> = Vec::with_capacity(256);

    for block in &blocks {
        let trimmed = block.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Collect block chars once into a reusable buffer for char counts, word extraction,
        // and sentence boundary detection (zero per-block or per-word heap allocations).
        block_chars_buf.clear();
        let mut block_non_space = 0usize;
        for ch in trimmed.chars() {
            if !ch.is_whitespace() {
                block_non_space += 1;
            }
            block_chars_buf.push(ch);
        }
        chars_with_spaces += block_chars_buf.len();
        chars_without_spaces += block_non_space;

        // Word extraction & syllable counting without allocating per-word Strings.
        let mut block_words = 0usize;
        for_each_word(trimmed, |token| {
            block_words += 1;
            syllables += count_syllables(token);

            normalize_frequency_word_into(token, &mut norm_scratch);
            if !norm_scratch.is_empty() && norm_scratch.chars().any(char::is_alphabetic) {
                if let Some(count) = freq_map.get_mut(norm_scratch.as_str()) {
                    *count += 1;
                } else {
                    freq_map.insert(norm_scratch.clone(), 1);
                }
            }
        });

        if block_words > 0 {
            paragraphs += 1;
            words += block_words;
            sentences += count_sentences_in_chars(&block_chars_buf).max(1);
        }
    }

    let avg_sentence_length = if sentences > 0 {
        words as f64 / sentences as f64
    } else {
        0.0
    };

    let reading_time_seconds = if words == 0 {
        0
    } else {
        ((words as f64 / wpm as f64) * 60.0).ceil().max(1.0) as u64
    };

    let (flesch_reading_ease, flesch_kincaid_grade) = if words > 0 && sentences > 0 {
        let asl = words as f64 / sentences as f64;
        let asw = syllables as f64 / words as f64;
        let ease = 206.835 - (1.015 * asl) - (84.6 * asw);
        let grade = ((0.39 * asl) + (11.8 * asw) - 15.59).max(0.0);
        (Some(ease), Some(grade))
    } else {
        (None, None)
    };

    let mut all_entries: Vec<WordFrequency> = freq_map
        .into_iter()
        .map(|(word, count)| WordFrequency { word, count })
        .collect();
    all_entries.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.word.cmp(&b.word)));

    let word_frequencies_no_stop: Vec<WordFrequency> = all_entries
        .iter()
        .filter(|entry| !is_stop_word(&entry.word))
        .take(MAX_FREQUENCY_ENTRIES)
        .cloned()
        .collect();

    all_entries.truncate(MAX_FREQUENCY_ENTRIES);

    DocumentStats {
        revision,
        words,
        chars_with_spaces,
        chars_without_spaces,
        sentences,
        paragraphs,
        syllables,
        avg_sentence_length,
        reading_wpm: wpm,
        reading_time_seconds,
        flesch_reading_ease,
        flesch_kincaid_grade,
        word_frequencies_all: all_entries,
        word_frequencies_no_stop,
    }
}

/// Parse Markdown body into clean prose blocks (stripping syntax markers, link URLs,
/// and horizontal rules while preserving paragraph/heading/list/table boundaries).
fn extract_markdown_blocks(body: &str) -> Vec<String> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(body, options);

    let mut blocks = Vec::new();
    let mut current = String::new();
    let mut in_table_cell = false;

    let flush = |buf: &mut String, out: &mut Vec<String>| {
        if !buf.trim().is_empty() {
            out.push(std::mem::take(buf));
        } else {
            buf.clear();
        }
    };

    for event in parser {
        match event {
            Event::Start(Tag::TableCell) => {
                in_table_cell = true;
                if !current.is_empty() && !current.ends_with(' ') {
                    current.push(' ');
                }
            }
            Event::End(TagEnd::TableCell) => {
                in_table_cell = false;
            }
            Event::Start(
                Tag::Paragraph | Tag::Heading { .. } | Tag::CodeBlock(_) | Tag::TableRow,
            ) => {
                flush(&mut current, &mut blocks);
            }
            Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::CodeBlock
                | TagEnd::BlockQuote(_)
                | TagEnd::TableRow,
            ) => {
                flush(&mut current, &mut blocks);
            }
            Event::Text(text) | Event::Code(text) => {
                if !current.is_empty()
                    && !in_table_cell
                    && !current.ends_with(|c: char| c.is_whitespace())
                    && text.starts_with(|c: char| c.is_alphanumeric())
                {
                    // Keep contiguous inline spans intact (`**foo**bar` -> `foobar`).
                }
                current.push_str(&text);
            }
            Event::SoftBreak | Event::HardBreak => {
                if !current.ends_with(' ') {
                    current.push(' ');
                }
            }
            Event::Rule
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::FootnoteReference(_)
            | Event::TaskListMarker(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::Start(_)
            | Event::End(_) => {}
        }
    }
    flush(&mut current, &mut blocks);

    blocks
}

/// Stream word slices from a plain-text block without allocating per-word Strings.
/// Words may contain internal apostrophes (`'` / `’`) and hyphens (`-`).
fn for_each_word<F: FnMut(&str)>(text: &str, mut visit: F) {
    let mut iter = text.char_indices().peekable();
    let mut word_start: Option<usize> = None;

    while let Some((idx, ch)) = iter.next() {
        let is_internal_connector = word_start.is_some()
            && (ch == '\'' || ch == '\u{2019}' || ch == '-')
            && iter.peek().is_some_and(|&(_, next)| next.is_alphanumeric());

        if ch.is_alphanumeric() || is_internal_connector {
            if word_start.is_none() {
                word_start = Some(idx);
            }
        } else if let Some(start) = word_start.take() {
            visit(&text[start..idx]);
        }
    }
    if let Some(start) = word_start {
        visit(&text[start..]);
    }
}

fn normalize_frequency_word_into(word: &str, out: &mut String) {
    out.clear();
    for ch in word.chars() {
        if ch == '\u{2019}' {
            out.push('\'');
        } else if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    // Trim leading/trailing apostrophes and hyphens in place.
    let trimmed_end = out.trim_end_matches(['\'', '-']).len();
    out.truncate(trimmed_end);
    let leading_trim = out.len() - out.trim_start_matches(['\'', '-']).len();
    if leading_trim > 0 {
        out.drain(..leading_trim);
    }
}

/// Count sentences in a single prose block, handling abbreviations (`Dr.`, `e.g.`, etc.),
/// ellipses (`...`), and decimal numbers (`3.14`).
fn count_sentences_in_chars(chars: &[char]) -> usize {
    let len = chars.len();
    let mut count = 0usize;
    let mut has_word_since_term = false;
    let mut i = 0usize;

    while i < len {
        let ch = chars[i];
        if ch.is_alphanumeric() {
            has_word_since_term = true;
            i += 1;
            continue;
        }

        if matches!(ch, '.' | '!' | '?') && has_word_since_term {
            // Skip decimal numbers like `3.14`.
            if ch == '.'
                && i > 0
                && chars[i - 1].is_ascii_digit()
                && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
            {
                i += 1;
                continue;
            }

            // Skip common abbreviations ending with `.`.
            if ch == '.' && is_abbreviation_before(chars, i) {
                i += 1;
                continue;
            }

            // Consume consecutive terminal punctuation (`...`, `?!`, `!!`) and closing quotes/parens.
            while i + 1 < len && matches!(chars[i + 1], '.' | '!' | '?') {
                i += 1;
            }
            while i + 1 < len
                && matches!(
                    chars[i + 1],
                    '"' | '\'' | '\u{201d}' | '\u{2019}' | ')' | ']'
                )
            {
                i += 1;
            }

            // Period followed immediately by a non-whitespace character (e.g. `foo.bar` or `e.g.`)
            // is not a sentence boundary.
            if ch == '.' && chars.get(i + 1).is_some_and(|next| !next.is_whitespace()) {
                i += 1;
                continue;
            }

            count += 1;
            has_word_since_term = false;
        }

        i += 1;
    }

    if has_word_since_term {
        count += 1;
    }
    count
}

fn is_abbreviation_before(chars: &[char], dot_idx: usize) -> bool {
    let mut start = dot_idx;
    while start > 0 && chars[start - 1].is_alphabetic() {
        start -= 1;
    }
    let word_len = dot_idx - start;
    if word_len == 0 || word_len > 4 {
        return false;
    }
    let mut buf = [0u8; 4];
    for (dst, &ch) in buf[..word_len].iter_mut().zip(&chars[start..dot_idx]) {
        if !ch.is_ascii_alphabetic() {
            return false;
        }
        *dst = ch.to_ascii_lowercase() as u8;
    }
    matches!(
        &buf[..word_len],
        b"mr"
            | b"mrs"
            | b"ms"
            | b"dr"
            | b"prof"
            | b"sr"
            | b"jr"
            | b"st"
            | b"vs"
            | b"etc"
            | b"eg"
            | b"ie"
            | b"fig"
            | b"no"
            | b"vol"
            | b"inc"
            | b"ltd"
    )
}

/// Estimate English syllable count for a word (minimum 1 for any non-empty word).
pub fn count_syllables(word: &str) -> usize {
    // Handle hyphenated words by summing component syllables.
    if word.contains('-') {
        let sum: usize = word
            .split('-')
            .filter(|part| !part.is_empty())
            .map(count_syllables)
            .sum();
        return sum.max(1);
    }

    // Fast zero-allocation stack path for all standard English words (<= 64 ASCII letters).
    let mut stack_buf = [0u8; 64];
    let mut stack_len = 0usize;
    let mut heap_buf: Vec<u8> = Vec::new();
    for b in word.bytes() {
        if b.is_ascii_alphabetic() {
            let lc = b.to_ascii_lowercase();
            if stack_len < stack_buf.len() && heap_buf.is_empty() {
                stack_buf[stack_len] = lc;
                stack_len += 1;
            } else {
                if heap_buf.is_empty() {
                    heap_buf.extend_from_slice(&stack_buf[..stack_len]);
                }
                heap_buf.push(lc);
            }
        }
    }
    let letters: &[u8] = if heap_buf.is_empty() {
        &stack_buf[..stack_len]
    } else {
        &heap_buf
    };

    if letters.len() <= 3 {
        return 1;
    }

    let is_vowel = |c: u8| matches!(c, b'a' | b'e' | b'i' | b'o' | b'u' | b'y');

    let mut count = 0usize;
    let mut prev_vowel = false;
    for &c in letters {
        let v = is_vowel(c);
        if v && !prev_vowel {
            count += 1;
        }
        prev_vowel = v;
    }

    let len = letters.len();
    // Silent trailing `e` (except consonant + `le`, e.g., "table", "simple").
    if letters[len - 1] == b'e' {
        let is_consonant_le = len >= 3 && letters[len - 2] == b'l' && !is_vowel(letters[len - 3]);
        if !is_consonant_le && count > 1 {
            count -= 1;
        }
    }

    // Common silent `-ed` ending (unless preceded by `t` or `d`, e.g., "created", "needed").
    if len >= 4
        && letters[len - 2] == b'e'
        && letters[len - 1] == b'd'
        && !matches!(letters[len - 3], b't' | b'd')
        && !is_vowel(letters[len - 3])
        && count > 1
    {
        count -= 1;
    }

    // Two-syllable vowel splits like `ia`, `io` (not `tion`/`sion`), `eo`, `ua`, `ui` (in `flu-id`, `cre-a-ted`).
    for i in 0..len.saturating_sub(1) {
        let pair = (letters[i], letters[i + 1]);
        if matches!(
            pair,
            (b'i', b'a') | (b'e', b'a') | (b'e', b'o') | (b'u', b'a')
        ) {
            // Avoid inflating common single-syllable digraphs like "read", "great", "head".
            if pair == (b'e', b'a') {
                // Only split "cre-at..." / "re-al..." / "i-de-a".
                let is_create = i >= 2
                    && letters[i - 2] == b'c'
                    && letters[i - 1] == b'r'
                    && letters.get(i + 2) == Some(&b't');
                let is_idea = i >= 2 && letters[i - 2] == b'i' && letters[i - 1] == b'd';
                if is_create || is_idea {
                    count += 1;
                }
            } else if pair == (b'i', b'a') {
                // e.g. "di-al", "vi-a", "me-di-a", but not "spe-cial" (`cial`/`tial`).
                let before = i.checked_sub(1).map(|idx| letters[idx]);
                if !matches!(before, Some(b'c' | b't')) {
                    count += 1;
                }
            } else {
                count += 1;
            }
        }
    }

    count.max(1)
}

/// Returns `true` if `word` (already lowercase) is a common English stop word.
pub fn is_stop_word(word: &str) -> bool {
    STOP_WORDS.binary_search(&word).is_ok()
}

/// Sorted list of common English stop words for O(log N) binary search.
const STOP_WORDS: &[&str] = &[
    "a", "about", "after", "again", "all", "also", "am", "an", "and", "any", "are", "aren't", "as",
    "at", "back", "be", "because", "been", "before", "being", "between", "both", "but", "by",
    "can", "can't", "come", "could", "day", "did", "didn't", "do", "does", "doesn't", "don't",
    "during", "each", "even", "few", "first", "for", "from", "further", "get", "give", "go", "had",
    "has", "have", "he", "her", "here", "him", "his", "how", "i", "i'm", "if", "in", "into", "is",
    "isn't", "it", "it's", "its", "just", "know", "like", "look", "make", "may", "me", "might",
    "more", "most", "much", "must", "my", "new", "no", "not", "now", "of", "on", "once", "one",
    "only", "or", "other", "our", "out", "over", "own", "same", "say", "see", "shall", "she",
    "should", "so", "some", "such", "take", "than", "that", "the", "their", "them", "then",
    "there", "these", "they", "think", "this", "through", "time", "to", "too", "two", "under",
    "up", "us", "use", "very", "want", "was", "wasn't", "way", "we", "well", "were", "weren't",
    "what", "when", "where", "which", "while", "who", "why", "will", "with", "won't", "work",
    "would", "year", "you", "your",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::generate_synthetic_markdown;
    use std::time::Instant;

    #[test]
    fn stop_words_array_is_strictly_sorted() {
        assert!(STOP_WORDS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn excludes_yaml_frontmatter_and_markdown_urls() {
        let doc = "---\n\
title: Frontmatter Words Should Not Count\n\
tags: alpha beta gamma\n\
---\n\n\
# Heading\n\n\
The **quick** brown fox jumps over the [lazy dog](https://example.com/very/long/url/that/must/not/count).\n";

        let stats = compute_stats(doc, 7, 225);
        assert_eq!(stats.revision, 7);
        // Heading ("Heading") + 9 words in sentence = 10 words.
        assert_eq!(stats.words, 10);
        assert_eq!(stats.paragraphs, 2);
        assert_eq!(stats.sentences, 2);
        assert!(!stats.word_frequencies_all.iter().any(|w| w.word == "https"));
        assert!(
            !stats
                .word_frequencies_all
                .iter()
                .any(|w| w.word == "frontmatter")
        );
    }

    #[test]
    fn counts_chars_sentences_paragraphs_and_reading_time() {
        let doc =
            "Dr. Smith wrote 3.14 pages. Did he stop? No!\n\nSecond paragraph has four words.";
        let stats = compute_stats(doc, 1, 225);

        assert_eq!(stats.paragraphs, 2);
        // Block 1: 3 sentences ("Dr. Smith wrote 3.14 pages.", "Did he stop?", "No!")
        // Block 2: 1 sentence
        assert_eq!(stats.sentences, 4);
        // Words: Dr, Smith, wrote, 3, 14, pages, Did, he, stop, No, Second, paragraph, has, four, words
        assert!(stats.words >= 14);
        assert!(stats.chars_with_spaces > stats.chars_without_spaces);
        assert!(stats.reading_time_seconds >= 1);
        assert!(stats.flesch_reading_ease.is_some());
        assert!(stats.flesch_kincaid_grade.is_some());
    }

    #[test]
    fn syllable_counter_matches_common_english_words() {
        assert_eq!(count_syllables("cat"), 1);
        assert_eq!(count_syllables("make"), 1);
        assert_eq!(count_syllables("water"), 2);
        assert_eq!(count_syllables("table"), 2);
        assert_eq!(count_syllables("simple"), 2);
        assert_eq!(count_syllables("created"), 3);
        assert_eq!(count_syllables("university"), 5);
        assert_eq!(count_syllables("well-known"), 2);
    }

    #[test]
    fn readability_distinguishes_simple_vs_complex_prose() {
        let simple = "The cat sat on the mat. The dog ran fast. It was a good day.";
        let complex = "The extraordinarily incomprehensible bureaucratic administration systematically implemented multifaceted organizational methodologies.";

        let simple_stats = compute_stats(simple, 1, 225);
        let complex_stats = compute_stats(complex, 2, 225);

        assert!(
            simple_stats.flesch_reading_ease.unwrap() > complex_stats.flesch_reading_ease.unwrap()
        );
        assert!(
            simple_stats.flesch_kincaid_grade.unwrap()
                < complex_stats.flesch_kincaid_grade.unwrap()
        );
    }

    #[test]
    fn word_frequency_and_stop_word_filter() {
        let doc =
            "The writer writes. The writer edits the draft and the writer polishes the draft.";
        let stats = compute_stats(doc, 1, 225);

        let all = stats.top_words(false);
        assert_eq!(all[0].word, "the");
        assert_eq!(all[0].count, 5);

        let filtered = stats.top_words(true);
        assert_eq!(filtered[0].word, "writer");
        assert_eq!(filtered[0].count, 3);
        assert_eq!(filtered[1].word, "draft");
        assert_eq!(filtered[1].count, 2);
        assert!(!filtered.iter().any(|w| w.word == "the"));
    }

    #[test]
    fn empty_document_returns_zeroed_stats() {
        let stats = compute_stats("", 3, 225);
        assert_eq!(stats.words, 0);
        assert_eq!(stats.sentences, 0);
        assert_eq!(stats.paragraphs, 0);
        assert_eq!(stats.flesch_reading_ease, None);
        assert_eq!(stats.flesch_kincaid_grade, None);
        assert_eq!(stats.reading_time_display(), "0 min");
        assert_eq!(stats.readability_band(), "—");
    }

    #[test]
    fn fifty_thousand_word_stats_is_fast() {
        let text = generate_synthetic_markdown(50_000);
        let start = Instant::now();
        let stats = compute_stats(&text, 1, 225);
        let elapsed = start.elapsed();
        eprintln!(
            "Stats 50k-word compute: {} words, {} sentences, Flesch {:.1} in {:?}",
            stats.words,
            stats.sentences,
            stats.flesch_reading_ease.unwrap_or(0.0),
            elapsed
        );
        assert!(stats.words >= 45_000);
        assert!(elapsed.as_millis() < 2_000);
    }
}
