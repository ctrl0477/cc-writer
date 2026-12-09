//! Pure Rust domain engine for CC Writer.
//!
//! This crate intentionally has zero dependency on GPUI, AppKit, or Metal so
//! all text editing, Vim transitions, Markdown parsing, proofing, stats, and
//! vault operations can be compiled and tested headlessly.

pub mod buffer;
pub mod config;
pub mod export;
pub mod markdown;
pub mod markdown_fmt;
pub mod proof;
pub mod stats;
pub mod theme;
pub mod vault;
pub mod vim;

/// Verify that the core domain crate links and initializes Harper cleanly.
pub fn harper_ready() -> bool {
    let _dict = harper_core::spell::FstDictionary::curated();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harper_curated_dictionary_loads() {
        assert!(harper_ready());
    }
}
