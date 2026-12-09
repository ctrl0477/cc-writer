//! Zero-dependency Apple Silicon performance benchmark harness for `ccw-core`.
//!
//! Run with: `cargo bench -p ccw-core`
//!
//! Measures 10,000-word and 50,000-word latencies (min / median / p95 / max) across:
//! - Ropey buffer edits & undo/redo
//! - CommonMark + GFM + YAML frontmatter Markdown parsing & cache sync
//! - Sentence & Paragraph Focus Dimming range computation
//! - Writing statistics, readability, and word frequency analysis
//! - Comment live offset tracking & fuzzy re-anchoring
//! - Vim incremental regex search
//! - Harper local proofing (full pass & generation-stamped early cancellation)

use ccw_core::buffer::{TextBuffer, generate_synthetic_markdown};
use ccw_core::config::{FocusDimmingMode, ProofingConfig};
use ccw_core::markdown::{MarkdownCache, MarkdownDocument, active_focus_range};
use ccw_core::proof::{ProofRequest, analyze_document};
use ccw_core::stats::compute_stats;
use ccw_core::vault::DocumentComments;
use ccw_core::vim::search::SearchState;
use std::collections::HashSet;
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

struct BenchStats {
    min: Duration,
    median: Duration,
    p95: Duration,
    max: Duration,
}

fn measure<F: FnMut()>(warmup: usize, iters: usize, mut f: F) -> BenchStats {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed());
    }
    samples.sort_unstable();
    let len = samples.len();
    let min = samples[0];
    let median = samples[len / 2];
    let p95 = samples[((len * 95) / 100).min(len - 1)];
    let max = samples[len - 1];
    BenchStats {
        min,
        median,
        p95,
        max,
    }
}

fn fmt_dur(d: Duration) -> String {
    let us = d.as_secs_f64() * 1_000_000.0;
    if us < 1_000.0 {
        format!("{us:7.1} µs")
    } else {
        format!("{:7.2} ms", us / 1_000.0)
    }
}

fn print_row(name: &str, stats: &BenchStats) {
    println!(
        "  {name:<42} min {}  med {}  p95 {}  max {}",
        fmt_dur(stats.min),
        fmt_dur(stats.median),
        fmt_dur(stats.p95),
        fmt_dur(stats.max),
    );
}

fn bench_scale(label: &str, word_target: usize) {
    let text = generate_synthetic_markdown(word_target);
    let lines = text.lines().count();
    let bytes_kb = text.len() as f64 / 1024.0;
    println!("\n=== {label} ({bytes_kb:.1} KiB, {lines} lines) ===");

    // 1. Rope single-character insert + backspace + undo/redo in the middle of the doc.
    let mut buf = TextBuffer::from_str(&text);
    let mid = buf.clamp_to_char_boundary(buf.len_bytes() / 2);
    buf.set_cursor(mid);
    let rope_edit = measure(5, 200, || {
        buf.insert_at_selection("x");
        buf.backspace();
        black_box(buf.revision());
    });
    print_row("rope insert+backspace (mid-doc)", &rope_edit);

    // 2. Markdown full parse.
    let md_parse = measure(2, 20, || {
        let doc = MarkdownDocument::parse(&text, 1);
        black_box(doc.len_lines());
    });
    print_row("markdown full parse", &md_parse);

    // 2b. MarkdownCache sync after single-char prose edit in middle of doc.
    let mut md_cache = MarkdownCache::new();
    let mut edit_buf = TextBuffer::from_str(&text);
    md_cache.sync(&edit_buf);
    let edit_pos = edit_buf.clamp_to_char_boundary(edit_buf.len_bytes() / 2);
    edit_buf.set_cursor(edit_pos);
    let md_sync_edit = measure(2, 30, || {
        edit_buf.insert_at_selection("a");
        md_cache.sync(&edit_buf);
        black_box(md_cache.document().len_lines());
        edit_buf.backspace();
        md_cache.sync(&edit_buf);
    });
    print_row("markdown sync (2 prose keystrokes)", &md_sync_edit);

    // 3. Focus Dimming active range (Sentence & Paragraph).
    let doc = MarkdownDocument::parse(&text, 1);
    let focus_sentence = measure(10, 500, || {
        let r = active_focus_range(&buf, &doc, FocusDimmingMode::Sentence);
        black_box(r);
    });
    print_row("focus range (Sentence)", &focus_sentence);

    let focus_para = measure(10, 500, || {
        let r = active_focus_range(&buf, &doc, FocusDimmingMode::Paragraph);
        black_box(r);
    });
    print_row("focus range (Paragraph)", &focus_para);

    // 4. Stats computation.
    let stats_bench = measure(2, 20, || {
        let s = compute_stats(&text, 1, 225);
        black_box(s.words);
    });
    print_row("stats compute (words/readability/freq)", &stats_bench);

    // 5. Comments fuzzy re-anchor (16 comments distributed across document).
    let mut comments = DocumentComments::default();
    let step = (buf.len_bytes() / 18).max(32);
    for i in 1..=16 {
        let start = buf.clamp_to_char_boundary(i * step);
        let end = buf.clamp_to_char_boundary((start + 24).min(buf.len_bytes()));
        if start < end {
            comments.add_comment(&buf, start..end, format!("Review note #{i}"));
        }
    }
    let comments_reanchor = measure(2, 20, || {
        comments.reanchor_all(&buf);
        black_box(comments.items().len());
    });
    print_row("comments fuzzy reanchor (16 notes)", &comments_reanchor);

    // 6. Vim incremental regex search.
    let mut search = SearchState::new();
    let search_bench = measure(2, 30, || {
        let m = search.sync_matches(&buf, "sentence");
        black_box(m.len());
        search = SearchState::new();
    });
    print_row("vim regex search ('sentence')", &search_bench);

    // 7. Harper proofing (full pass + cancellation latency).
    let req = ProofRequest {
        text: text.clone(),
        revision: 1,
        config: ProofingConfig::default(),
        global_dictionary: Vec::new(),
        vault_dictionary: Vec::new(),
        ignored: HashSet::new(),
    };
    let harper_full = measure(1, 3, || {
        let report = analyze_document(&req, None).unwrap();
        black_box(report.len());
    });
    print_row("harper full proof pass", &harper_full);

    let generation = AtomicU64::new(1);
    let cancel_bench = measure(1, 10, || {
        generation.store(2, Ordering::Relaxed);
        let res = analyze_document(&req, Some((&generation, 1)));
        black_box(res.is_none());
    });
    print_row("harper immediate cancellation check", &cancel_bench);
}

fn main() {
    println!("CC Writer — ccw-core Performance Benchmarks (Apple Silicon)");
    bench_scale("10,000-word manuscript", 10_000);
    bench_scale("50,000-word manuscript", 50_000);
    println!();
}
