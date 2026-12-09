use super::*;
use crate::buffer::TextBuffer;
use crate::config::FocusDimmingMode;

/// Helper that feeds a concise Vim keystroke sequence string into `VimEngine`.
/// Supports `<Esc>`, `<CR>`, `<BS>`, `<Tab>`, `<C-v>`, `<C-r>`, `<C-d>`, `<C-u>`, `<Up>`, `<Down>`.
fn feed(
    engine: &mut VimEngine,
    buffer: &mut TextBuffer,
    layout: &mut dyn MotionLayout,
    keys: &str,
) -> Vec<VimEffect> {
    feed_with_clipboard(engine, buffer, layout, keys, None)
}

fn feed_with_clipboard(
    engine: &mut VimEngine,
    buffer: &mut TextBuffer,
    layout: &mut dyn MotionLayout,
    keys: &str,
    clipboard: Option<&str>,
) -> Vec<VimEffect> {
    let mut all_effects = Vec::new();
    let mut chars = keys.chars().peekable();
    while let Some(ch) = chars.next() {
        let input = if ch == '<' {
            let mut token = String::new();
            let mut found_close = false;
            let mut clone_iter = chars.clone();
            for next_c in clone_iter.by_ref() {
                if next_c == '>' {
                    found_close = true;
                    break;
                }
                if next_c == '<' || token.len() > 8 {
                    break;
                }
                token.push(next_c);
            }
            if found_close {
                let parsed = match token.as_str() {
                    "Esc" => Some(KeyInput::esc()),
                    "CR" => Some(KeyInput::enter()),
                    "BS" => Some(KeyInput::backspace()),
                    "Tab" => Some(KeyInput::key(KeyCode::Tab)),
                    "Up" => Some(KeyInput::key(KeyCode::Up)),
                    "Down" => Some(KeyInput::key(KeyCode::Down)),
                    "Left" => Some(KeyInput::key(KeyCode::Left)),
                    "Right" => Some(KeyInput::key(KeyCode::Right)),
                    s if s.starts_with("C-") && s.len() == 3 => {
                        Some(KeyInput::ctrl(s.chars().nth(2).unwrap()))
                    }
                    _ => None,
                };
                if let Some(k) = parsed {
                    for _ in 0..=token.len() {
                        chars.next();
                    }
                    k
                } else {
                    KeyInput::char('<')
                }
            } else {
                KeyInput::char('<')
            }
        } else {
            KeyInput::char(ch)
        };
        all_effects.extend(engine.handle_key(input, buffer, layout, clipboard));
    }
    all_effects
}

/// Mock wrapped layout where every logical line wraps every `wrap_cols` characters.
struct MockWrappedLayout {
    wrap_cols: usize,
    top_line: usize,
    bottom_line: usize,
}

impl MotionLayout for MockWrappedLayout {
    fn move_visual_lines(
        &mut self,
        buffer: &TextBuffer,
        byte_offset: usize,
        delta_visual_lines: isize,
        desired_x: Option<f32>,
    ) -> (usize, f32) {
        // Build flat list of visual rows: (line_idx, start_col, end_col_excl).
        let mut rows: Vec<(usize, usize, usize)> = Vec::new();
        for l in 0..buffer.len_lines() {
            let len = buffer.line_text(l).chars().count();
            if len == 0 {
                rows.push((l, 0, 0));
            } else {
                let mut col = 0;
                while col < len {
                    let end = (col + self.wrap_cols).min(len);
                    rows.push((l, col, end));
                    col = end;
                }
            }
        }
        let cur_line = buffer.byte_to_line(byte_offset);
        let cur_col = byte_offset_to_char_col(buffer, byte_offset);
        let cur_row = rows
            .iter()
            .position(|&(l, s, e)| l == cur_line && (cur_col >= s && (cur_col < e || (s == e))))
            .unwrap_or(0);
        let local_col = cur_col.saturating_sub(rows[cur_row].1);
        let target_x = desired_x.unwrap_or(local_col as f32);
        let target_row = (cur_row as isize + delta_visual_lines)
            .clamp(0, rows.len().saturating_sub(1) as isize) as usize;
        let (tl, ts, te) = rows[target_row];
        let desired_col = ts + (target_x as usize);
        let clamped_col = if te == ts {
            ts
        } else {
            desired_col.min(te.saturating_sub(1))
        };
        let byte = line_char_col_to_byte(buffer, tl, clamped_col, true);
        (byte, target_x)
    }

    fn viewport_line_range(&self, buffer: &TextBuffer) -> (usize, usize) {
        let last = buffer.len_lines().saturating_sub(1);
        (self.top_line.min(last), self.bottom_line.min(last))
    }
}

#[test]
fn word_and_big_word_motions_and_counts() {
    let mut buf = TextBuffer::from_str("hello, world! foo-bar baz");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    feed(&mut engine, &mut buf, &mut layout, "w");
    assert_eq!(buf.cursor(), 5); // ','
    feed(&mut engine, &mut buf, &mut layout, "w");
    assert_eq!(buf.cursor(), 7); // 'world'
    feed(&mut engine, &mut buf, &mut layout, "e");
    assert_eq!(buf.cursor(), 11); // 'd'
    feed(&mut engine, &mut buf, &mut layout, "b");
    assert_eq!(buf.cursor(), 7); // 'w'
    feed(&mut engine, &mut buf, &mut layout, "ge");
    assert_eq!(buf.cursor(), 5); // ','

    // Big WORD motions skip punctuation attached to words.
    buf.set_cursor(0);
    feed(&mut engine, &mut buf, &mut layout, "2W");
    assert_eq!(buf.cursor(), 14); // 'foo-bar'
    feed(&mut engine, &mut buf, &mut layout, "E");
    assert_eq!(buf.cursor(), 20); // 'r'
    feed(&mut engine, &mut buf, &mut layout, "B");
    assert_eq!(buf.cursor(), 14); // 'f'
    feed(&mut engine, &mut buf, &mut layout, "gE");
    assert_eq!(buf.cursor(), 12); // '!'
}

#[test]
fn line_doc_pair_paragraph_sentence_and_char_search_motions() {
    let mut buf = TextBuffer::from_str(
        "  hello (world [nested])! Second sentence.\n\nThird paragraph. Fourth one.\n  last  ",
    );
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // ^, 0, $, g_
    feed(&mut engine, &mut buf, &mut layout, "^");
    assert_eq!(buf.cursor(), 2); // 'h'
    feed(&mut engine, &mut buf, &mut layout, "0");
    assert_eq!(buf.cursor(), 0);
    feed(&mut engine, &mut buf, &mut layout, "$");
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 1), ".");
    feed(&mut engine, &mut buf, &mut layout, "G");
    assert_eq!(buf.byte_to_line(buf.cursor()), 3);
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 1), "l");
    feed(&mut engine, &mut buf, &mut layout, "g_");
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 1), "t");

    // gg, 3G, % matching pairs
    feed(&mut engine, &mut buf, &mut layout, "gg");
    assert_eq!(buf.cursor(), 2);
    feed(&mut engine, &mut buf, &mut layout, "%");
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 1), ")");
    feed(&mut engine, &mut buf, &mut layout, "%");
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 1), "(");

    // f, F, t, T, ;, ,
    feed(&mut engine, &mut buf, &mut layout, "0fe");
    assert_eq!(buf.cursor(), 3); // 'e' in hello
    feed(&mut engine, &mut buf, &mut layout, ";");
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 1), "e"); // 'e' in nested
    let nested_e = buf.cursor();
    assert!(nested_e > 15);
    feed(&mut engine, &mut buf, &mut layout, ",");
    assert_eq!(buf.cursor(), 3);

    feed(&mut engine, &mut buf, &mut layout, "0to");
    assert_eq!(buf.cursor(), 5); // 'l' before 'o' in hello
    feed(&mut engine, &mut buf, &mut layout, ";");
    assert_eq!(buf.cursor(), 9); // 'w' before 'o' in world

    // Sentences ( and )
    feed(&mut engine, &mut buf, &mut layout, "gg)");
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 6), "Second");
    feed(&mut engine, &mut buf, &mut layout, "(");
    assert_eq!(buf.slice_bytes(buf.cursor()..buf.cursor() + 5), "hello");

    // Paragraphs { and }
    feed(&mut engine, &mut buf, &mut layout, "}");
    assert_eq!(buf.byte_to_line(buf.cursor()), 1); // blank line
    feed(&mut engine, &mut buf, &mut layout, "{");
    assert_eq!(buf.byte_to_line(buf.cursor()), 0);
}

#[test]
fn visual_line_motions_default_and_logical_swap_plus_viewport_motions() {
    // Line 0 has 25 chars -> wraps into 3 visual rows of 10 chars each.
    let mut buf =
        TextBuffer::from_str("0123456789abcdefghijKLMNO\nline two\nline three\nline four");
    let mut engine = VimEngine::new(VimConfig {
        visual_line_motions: true,
        ..VimConfig::default()
    });
    let mut layout = MockWrappedLayout {
        wrap_cols: 10,
        top_line: 0,
        bottom_line: 3,
    };

    // With visual_line_motions = true, `j` moves to next visual row (col 10 = 'a').
    feed(&mut engine, &mut buf, &mut layout, "ll"); // col 2 ('2')
    assert_eq!(buf.cursor(), 2);
    feed(&mut engine, &mut buf, &mut layout, "j");
    assert_eq!(buf.cursor(), 12); // 'c' (row 1, col 2)
    feed(&mut engine, &mut buf, &mut layout, "k");
    assert_eq!(buf.cursor(), 2); // back to '2'

    // `gj` moves by logical line to line 1!
    feed(&mut engine, &mut buf, &mut layout, "gj");
    assert_eq!(buf.byte_to_line(buf.cursor()), 1);

    // Swap config to logical `j`/`k` and visual `gj`/`gk`.
    engine.config.visual_line_motions = false;
    buf.set_cursor(2);
    feed(&mut engine, &mut buf, &mut layout, "j");
    assert_eq!(buf.byte_to_line(buf.cursor()), 1);
    buf.set_cursor(2);
    feed(&mut engine, &mut buf, &mut layout, "gj");
    assert_eq!(buf.cursor(), 12);

    // Viewport motions H / M / L and scroll commands zz / zt / zb.
    let eff = feed(&mut engine, &mut buf, &mut layout, "L");
    assert!(eff.is_empty());
    assert_eq!(buf.byte_to_line(buf.cursor()), 3);
    feed(&mut engine, &mut buf, &mut layout, "M");
    assert_eq!(buf.byte_to_line(buf.cursor()), 1);
    feed(&mut engine, &mut buf, &mut layout, "H");
    assert_eq!(buf.byte_to_line(buf.cursor()), 0);

    assert_eq!(
        feed(&mut engine, &mut buf, &mut layout, "zz"),
        vec![VimEffect::Scroll(ScrollCommand::CenterCursor)]
    );
    assert_eq!(
        feed(&mut engine, &mut buf, &mut layout, "zt"),
        vec![VimEffect::Scroll(ScrollCommand::CursorToTop)]
    );
    assert_eq!(
        feed(&mut engine, &mut buf, &mut layout, "zb"),
        vec![VimEffect::Scroll(ScrollCommand::CursorToBottom)]
    );
}

#[test]
fn operators_shorthands_and_change_word_semantics() {
    let mut buf = TextBuffer::from_str("alpha beta gamma\ndelta epsilon");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // `cw` keeps trailing space (acts like `ce` on word).
    feed(&mut engine, &mut buf, &mut layout, "cwONE<Esc>");
    assert_eq!(buf.text(), "ONE beta gamma\ndelta epsilon");
    assert_eq!(engine.mode(), VimMode::Normal);

    // Single `u` undoes the entire `cwONE` session atomically!
    feed(&mut engine, &mut buf, &mut layout, "u");
    assert_eq!(buf.text(), "alpha beta gamma\ndelta epsilon");
    feed(&mut engine, &mut buf, &mut layout, "<C-r>");
    assert_eq!(buf.text(), "ONE beta gamma\ndelta epsilon");

    // `dw` removes word + trailing space.
    feed(&mut engine, &mut buf, &mut layout, "0dw");
    assert_eq!(buf.text(), "beta gamma\ndelta epsilon");

    // `dd` deletes line and `p` pastes below; `Y` yanks line and `P` pastes above.
    feed(&mut engine, &mut buf, &mut layout, "dd");
    assert_eq!(buf.text(), "delta epsilon");
    feed(&mut engine, &mut buf, &mut layout, "p");
    assert_eq!(buf.text(), "delta epsilon\nbeta gamma");

    // `>>` and `<<` indent/outdent.
    feed(&mut engine, &mut buf, &mut layout, "gg>>");
    assert_eq!(buf.text(), "    delta epsilon\nbeta gamma");
    feed(&mut engine, &mut buf, &mut layout, "<<");
    assert_eq!(buf.text(), "delta epsilon\nbeta gamma");

    // Case operators: `gUw`, `guw`, `~`
    feed(&mut engine, &mut buf, &mut layout, "0gUw");
    assert_eq!(buf.text(), "DELTA epsilon\nbeta gamma");
    feed(&mut engine, &mut buf, &mut layout, "guw");
    assert_eq!(buf.text(), "delta epsilon\nbeta gamma");
    feed(&mut engine, &mut buf, &mut layout, "3~");
    assert_eq!(buf.text(), "DELta epsilon\nbeta gamma");

    // `x`, `X`, `r`, `D`, `C`, `s`, `S`, `J`
    feed(&mut engine, &mut buf, &mut layout, "0x");
    assert_eq!(buf.text(), "ELta epsilon\nbeta gamma");
    feed(&mut engine, &mut buf, &mut layout, "lX");
    assert_eq!(buf.text(), "Lta epsilon\nbeta gamma");
    feed(&mut engine, &mut buf, &mut layout, "02rz");
    assert_eq!(buf.text(), "zza epsilon\nbeta gamma");
    feed(&mut engine, &mut buf, &mut layout, "wD");
    assert_eq!(buf.text(), "zza \nbeta gamma");
    feed(&mut engine, &mut buf, &mut layout, "J");
    assert_eq!(buf.text(), "zza beta gamma");
    feed(&mut engine, &mut buf, &mut layout, "0sB<Esc>");
    assert_eq!(buf.text(), "Bza beta gamma");
    feed(&mut engine, &mut buf, &mut layout, "wCend<Esc>");
    assert_eq!(buf.text(), "Bza end");
    feed(&mut engine, &mut buf, &mut layout, "Sfresh<Esc>");
    assert_eq!(buf.text(), "fresh");
}

#[test]
fn gq_reflows_long_prose_paragraphs() {
    let mut buf = TextBuffer::from_str(
        "The quick brown fox jumps over the lazy dog again and again in a very long sentence.\n\nSecond paragraph stays separate.",
    );
    let mut engine = VimEngine::new(VimConfig {
        reflow_width: 30,
        ..VimConfig::default()
    });
    let mut layout = LogicalMotionLayout::new();

    feed(&mut engine, &mut buf, &mut layout, "gqip");
    for line in buf.text().split("\n\n").next().unwrap().lines() {
        assert!(line.len() <= 30, "line too long: {line}");
    }
    assert!(buf.text().ends_with("\n\nSecond paragraph stays separate."));
}

#[test]
fn text_objects_cover_words_sentences_paragraphs_quotes_and_delimiters() {
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // iw / aw / iW / aW
    let mut buf = TextBuffer::from_str("foo bar-baz qux");
    buf.set_cursor(5); // 'a' in bar-baz
    feed(&mut engine, &mut buf, &mut layout, "diw");
    assert_eq!(buf.text(), "foo -baz qux");

    let mut buf = TextBuffer::from_str("foo bar-baz qux");
    buf.set_cursor(5);
    feed(&mut engine, &mut buf, &mut layout, "daW");
    assert_eq!(buf.text(), "foo qux");

    // Quotes: i", a", i', i`
    let mut buf = TextBuffer::from_str(r#"say "hello world" and `code` now"#);
    buf.set_cursor(0); // before quotes -> Vim jumps forward to quotes on same line!
    feed(&mut engine, &mut buf, &mut layout, "ci\"hi<Esc>");
    assert_eq!(buf.text(), r#"say "hi" and `code` now"#);
    feed(&mut engine, &mut buf, &mut layout, "da`");
    assert_eq!(buf.text(), r#"say "hi" and  now"#);

    // Paired delimiters with nesting and count (`i(`, `2i(`, `a[`, `i{`, `a<`)
    let mut buf = TextBuffer::from_str("outer(inner(core) [arr] {obj} <tag>)");
    buf.set_cursor(13); // 'o' in core
    feed(&mut engine, &mut buf, &mut layout, "ci(X<Esc>");
    assert_eq!(buf.text(), "outer(inner(X) [arr] {obj} <tag>)");
    feed(&mut engine, &mut buf, &mut layout, "2di(");
    assert_eq!(buf.text(), "outer()");

    let mut buf = TextBuffer::from_str("a [1, 2] {k: v} <T>");
    buf.set_cursor(4);
    feed(&mut engine, &mut buf, &mut layout, "da[");
    assert_eq!(buf.text(), "a  {k: v} <T>");
    feed(&mut engine, &mut buf, &mut layout, "ci{Z<Esc>");
    assert_eq!(buf.text(), "a  {Z} <T>");
    feed(&mut engine, &mut buf, &mut layout, "di<");
    assert_eq!(buf.text(), "a  {Z} <>");

    // Sentences (`is` / `as`) and Paragraphs (`ip` / `ap`)
    let mut buf = TextBuffer::from_str("First sentence. Second sentence. Third one.");
    buf.set_cursor(20); // inside Second
    feed(&mut engine, &mut buf, &mut layout, "das");
    assert_eq!(buf.text(), "First sentence. Third one.");

    let mut buf = TextBuffer::from_str("para1 a\npara1 b\n\npara2 a");
    buf.set_cursor(0);
    feed(&mut engine, &mut buf, &mut layout, "dap");
    assert_eq!(buf.text(), "para2 a");
}

#[test]
fn registers_unnamed_numbered_named_append_blackhole_and_clipboard() {
    let mut buf = TextBuffer::from_str("line one\nline two\nline three");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // Named register `a` and append `A`.
    feed(&mut engine, &mut buf, &mut layout, "\"ayiw");
    assert_eq!(engine.registers.read(Some('a'), None).text, "line");
    feed(&mut engine, &mut buf, &mut layout, "w\"Ayiw");
    assert_eq!(engine.registers.read(Some('a'), None).text, "lineone");

    // Black-hole register `_` preserves unnamed `"` register.
    feed(&mut engine, &mut buf, &mut layout, "\"_dd");
    assert_eq!(engine.registers.read(None, None).text, "lineone");
    assert_eq!(buf.text(), "line two\nline three");

    // Numbered registers `1`..`9` shift on linewise deletes; `0` preserves last yank.
    feed(&mut engine, &mut buf, &mut layout, "yy");
    assert_eq!(engine.registers.read(Some('0'), None).text, "line two\n");
    feed(&mut engine, &mut buf, &mut layout, "dd");
    assert_eq!(engine.registers.read(Some('1'), None).text, "line two\n");
    feed(&mut engine, &mut buf, &mut layout, "dd");
    assert_eq!(engine.registers.read(Some('1'), None).text, "line three\n");
    assert_eq!(engine.registers.read(Some('2'), None).text, "line two\n");
    // Yank register `0` still holds the yank!
    assert_eq!(engine.registers.read(Some('0'), None).text, "line two\n");

    // System clipboard `+` write and read.
    let mut buf = TextBuffer::from_str("copy me");
    let eff = feed(&mut engine, &mut buf, &mut layout, "\"+yiw");
    assert!(eff.contains(&VimEffect::WriteClipboard("copy".to_string())));

    let mut buf = TextBuffer::from_str("paste: ");
    buf.set_cursor(6);
    feed_with_clipboard(&mut engine, &mut buf, &mut layout, "\"+p", Some("EXTERNAL"));
    assert_eq!(buf.text(), "paste: EXTERNAL");
}

#[test]
fn dot_repeat_works_across_edits_changes_and_insert_sessions() {
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // Repeat `ciw`
    let mut buf = TextBuffer::from_str("one two three");
    feed(&mut engine, &mut buf, &mut layout, "ciwX<Esc>w.");
    assert_eq!(buf.text(), "X X three");

    // Repeat `dw` and override count `2.`
    let mut buf = TextBuffer::from_str("a b c d e");
    feed(&mut engine, &mut buf, &mut layout, "dw2.");
    assert_eq!(buf.text(), "d e");

    // Repeat `A!<Esc>` across lines
    let mut buf = TextBuffer::from_str("row1\nrow2\nrow3");
    feed(&mut engine, &mut buf, &mut layout, "A!<Esc>j.j.");
    assert_eq!(buf.text(), "row1!\nrow2!\nrow3!");

    // Repeat `r*`
    let mut buf = TextBuffer::from_str("abcd");
    feed(&mut engine, &mut buf, &mut layout, "r*l.");
    assert_eq!(buf.text(), "**cd");

    // Counted insert `3iab<Esc>`
    let mut buf = TextBuffer::from_str("");
    feed(&mut engine, &mut buf, &mut layout, "3iab<Esc>");
    assert_eq!(buf.text(), "ababab");
}

#[test]
fn replace_mode_overwrites_and_backspace_restores() {
    let mut buf = TextBuffer::from_str("hello world");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    feed(&mut engine, &mut buf, &mut layout, "RHELLO<BS><BS>yy<Esc>");
    assert_eq!(buf.text(), "HELyy world");
    assert_eq!(engine.mode(), VimMode::Normal);

    // Undo restores entire Replace session atomically.
    feed(&mut engine, &mut buf, &mut layout, "u");
    assert_eq!(buf.text(), "hello world");
}

#[test]
fn visual_char_line_and_block_modes_including_block_insert() {
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // Visual Char (`v`) + `o` anchor swap + uppercase `U`.
    let mut buf = TextBuffer::from_str("hello world");
    feed(&mut engine, &mut buf, &mut layout, "vllllU");
    assert_eq!(buf.text(), "HELLO world");
    assert_eq!(engine.mode(), VimMode::Normal);

    // Visual Line (`V`) + delete.
    let mut buf = TextBuffer::from_str("a\nb\nc\nd");
    feed(&mut engine, &mut buf, &mut layout, "jVjd");
    assert_eq!(buf.text(), "a\nd");

    // Visual Block (`Ctrl+V`): column delete and block paste.
    let mut buf = TextBuffer::from_str("111 aaa\n222 bbb\n333 ccc");
    feed(&mut engine, &mut buf, &mut layout, "<C-v>jjllld");
    assert_eq!(buf.text(), "aaa\nbbb\nccc");
    feed(&mut engine, &mut buf, &mut layout, "0P");
    assert_eq!(buf.text(), "111 aaa\n222 bbb\n333 ccc");

    // Visual Block `I` inserts prefix across all selected lines in one undo group!
    let mut buf = TextBuffer::from_str("one\ntwo\nthree");
    feed(&mut engine, &mut buf, &mut layout, "<C-v>jjI- <Esc>");
    assert_eq!(buf.text(), "- one\n- two\n- three");
    feed(&mut engine, &mut buf, &mut layout, "u");
    assert_eq!(buf.text(), "one\ntwo\nthree");
}

#[test]
fn incremental_search_star_hash_and_nohlsearch() {
    let mut buf = TextBuffer::from_str("cat dog cat bird cat");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // Start `/dog` -> incremental cursor jumps immediately; Esc restores origin!
    buf.set_cursor(0);
    feed(&mut engine, &mut buf, &mut layout, "/dog");
    assert_eq!(engine.mode(), VimMode::Search(SearchDirection::Forward));
    assert_eq!(buf.cursor(), 4);
    feed(&mut engine, &mut buf, &mut layout, "<Esc>");
    assert_eq!(buf.cursor(), 0);
    assert_eq!(engine.mode(), VimMode::Normal);

    // Confirm `/cat<CR>`, then `n` and `N` and wrap-around.
    feed(&mut engine, &mut buf, &mut layout, "/cat<CR>");
    assert_eq!(buf.cursor(), 0);
    assert_eq!(engine.search_highlight_ranges(&buf).len(), 3);
    feed(&mut engine, &mut buf, &mut layout, "n");
    assert_eq!(buf.cursor(), 8);
    feed(&mut engine, &mut buf, &mut layout, "n");
    assert_eq!(buf.cursor(), 17);
    feed(&mut engine, &mut buf, &mut layout, "n"); // wraps back to 0
    assert_eq!(buf.cursor(), 0);
    feed(&mut engine, &mut buf, &mut layout, "N"); // backward wraps to 17
    assert_eq!(buf.cursor(), 17);

    // `:noh` clears highlights.
    feed(&mut engine, &mut buf, &mut layout, ":noh<CR>");
    assert!(engine.search_highlight_ranges(&buf).is_empty());

    // `*` searches forward for word under cursor with boundaries; `#` backward.
    buf.set_cursor(0);
    feed(&mut engine, &mut buf, &mut layout, "*");
    assert_eq!(buf.cursor(), 8);
    feed(&mut engine, &mut buf, &mut layout, "#");
    assert_eq!(buf.cursor(), 0);
}

#[test]
fn ex_substitutions_including_visual_range_and_interactive_confirm() {
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // `:s` current line (first only vs global)
    let mut buf = TextBuffer::from_str("foo bar foo\nfoo baz foo");
    feed(&mut engine, &mut buf, &mut layout, ":s/foo/qux/<CR>");
    assert_eq!(buf.text(), "qux bar foo\nfoo baz foo");

    // `:%s` with `g` and `i` flags
    let mut buf = TextBuffer::from_str("Foo bar foo\nFOO baz");
    feed(&mut engine, &mut buf, &mut layout, ":%s/foo/cat/gi<CR>");
    assert_eq!(buf.text(), "cat bar cat\ncat baz");

    // Visual selection `:'<,'>s`
    let mut buf = TextBuffer::from_str("x 1\nx 2\nx 3");
    feed(&mut engine, &mut buf, &mut layout, "Vj:s/x/Y/g<CR>");
    assert_eq!(buf.text(), "Y 1\nY 2\nx 3");

    // Interactive `:%s/a/Z/gc` with y, n, l, a, q
    let mut buf = TextBuffer::from_str("a1 a2 a3 a4");
    feed(&mut engine, &mut buf, &mut layout, ":%s/a/Z/gc<CR>");
    assert_eq!(engine.mode(), VimMode::ConfirmSubstitute);
    // y -> replace a1, n -> skip a2, l -> replace a3 and stop
    feed(&mut engine, &mut buf, &mut layout, "ynl");
    assert_eq!(engine.mode(), VimMode::Normal);
    assert_eq!(buf.text(), "Z1 a2 Z3 a4");
}

#[test]
fn ex_command_parser_and_proofing_keybindings() {
    assert_eq!(
        parse_ex_command("w").unwrap(),
        ExCommand::Write { path: None }
    );
    assert_eq!(
        parse_ex_command("w notes.md").unwrap(),
        ExCommand::Write {
            path: Some("notes.md".to_string())
        }
    );
    assert_eq!(
        parse_ex_command("q").unwrap(),
        ExCommand::Quit { force: false }
    );
    assert_eq!(
        parse_ex_command("q!").unwrap(),
        ExCommand::Quit { force: true }
    );
    assert_eq!(
        parse_ex_command("wq").unwrap(),
        ExCommand::WriteQuit {
            force: false,
            path: None
        }
    );
    assert_eq!(parse_ex_command("settings").unwrap(), ExCommand::Settings);
    assert_eq!(parse_ex_command("library").unwrap(), ExCommand::Library);
    assert_eq!(parse_ex_command("lib").unwrap(), ExCommand::Library);
    assert_eq!(parse_ex_command("proof").unwrap(), ExCommand::Proof);
    assert_eq!(
        parse_ex_command("reset-ignored").unwrap(),
        ExCommand::ResetIgnored
    );
    assert_eq!(
        parse_ex_command("reset_ignored").unwrap(),
        ExCommand::ResetIgnored
    );
    assert_eq!(parse_ex_command("comments").unwrap(), ExCommand::Comments);
    assert_eq!(parse_ex_command("archive").unwrap(), ExCommand::Archive);
    assert_eq!(parse_ex_command("stats").unwrap(), ExCommand::Stats);
    assert_eq!(parse_ex_command("find").unwrap(), ExCommand::Find);
    assert_eq!(parse_ex_command("focus").unwrap(), ExCommand::Focus(None));
    assert_eq!(
        parse_ex_command("focus sentence").unwrap(),
        ExCommand::Focus(Some(FocusDimmingMode::Sentence))
    );
    assert_eq!(parse_ex_command("render").unwrap(), ExCommand::Render(None));
    assert_eq!(
        parse_ex_command("render on").unwrap(),
        ExCommand::Render(Some(true))
    );
    assert_eq!(
        parse_ex_command("render off").unwrap(),
        ExCommand::Render(Some(false))
    );
    assert!(parse_ex_command("render bogus").is_err());
    assert_eq!(
        parse_ex_command("theme One Dark").unwrap(),
        ExCommand::Theme(Some("One Dark".to_string()))
    );
    assert_eq!(
        parse_ex_command("vault Journal").unwrap(),
        ExCommand::Vault(Some("Journal".to_string()))
    );
    assert_eq!(
        parse_ex_command("new-note").unwrap(),
        ExCommand::NewNote(None)
    );
    assert_eq!(
        parse_ex_command("new-note chapter-2").unwrap(),
        ExCommand::NewNote(Some("chapter-2".to_string()))
    );
    assert_eq!(
        parse_ex_command("new_note drafts/idea").unwrap(),
        ExCommand::NewNote(Some("drafts/idea".to_string()))
    );
    assert_eq!(
        parse_ex_command("new-folder").unwrap(),
        ExCommand::NewFolder(None)
    );
    assert_eq!(
        parse_ex_command("new-folder chapters").unwrap(),
        ExCommand::NewFolder(Some("chapters".to_string()))
    );
    assert_eq!(
        parse_ex_command("mkdir notes/2026").unwrap(),
        ExCommand::NewFolder(Some("notes/2026".to_string()))
    );
    assert_eq!(parse_ex_command("rename").unwrap(), ExCommand::Rename(None));
    assert_eq!(
        parse_ex_command("rename final-draft").unwrap(),
        ExCommand::Rename(Some("final-draft".to_string()))
    );
    assert_eq!(parse_ex_command("delete").unwrap(), ExCommand::Delete(None));
    assert_eq!(parse_ex_command("trash").unwrap(), ExCommand::Delete(None));
    assert_eq!(
        parse_ex_command("delete old-note").unwrap(),
        ExCommand::Delete(Some("old-note".to_string()))
    );
    assert_eq!(
        parse_ex_command("trash sub/old-folder").unwrap(),
        ExCommand::Delete(Some("sub/old-folder".to_string()))
    );
    assert_eq!(
        parse_ex_command("onboarding").unwrap(),
        ExCommand::Onboarding
    );
    assert_eq!(
        parse_ex_command("export").unwrap(),
        ExCommand::Export { path: None }
    );
    assert_eq!(
        parse_ex_command("export ~/Desktop/draft.docx").unwrap(),
        ExCommand::Export {
            path: Some("~/Desktop/draft.docx".to_string())
        }
    );
    assert_eq!(
        parse_ex_command("export-docx report").unwrap(),
        ExCommand::Export {
            path: Some("report".to_string())
        }
    );
    assert_eq!(
        parse_ex_command("comment").unwrap(),
        ExCommand::Comment { from_visual: false }
    );
    assert_eq!(
        parse_ex_command("'<,'>comment").unwrap(),
        ExCommand::Comment { from_visual: true }
    );
    assert_eq!(
        parse_ex_command("snapshot draft 1").unwrap(),
        ExCommand::Snapshot {
            label: Some("draft 1".to_string()),
            from_visual: false,
        }
    );
    assert_eq!(
        parse_ex_command("'<,'>snapshot excerpt").unwrap(),
        ExCommand::Snapshot {
            label: Some("excerpt".to_string()),
            from_visual: true,
        }
    );

    // Visual selection captures exact byte range when pressing `:` for `:comment` / `:snapshot`.
    let mut vbuf = TextBuffer::from_str("Hello focused prose world");
    let mut vengine = VimEngine::default();
    let mut vlayout = LogicalMotionLayout::new();
    let effects = feed(&mut vengine, &mut vbuf, &mut vlayout, "wve:comment<CR>");
    assert!(effects.contains(&VimEffect::ExecuteEx(ExCommand::Comment {
        from_visual: true
    })));
    let captured = vengine.last_visual_byte_range().unwrap();
    assert_eq!(vbuf.slice_bytes(captured), "focused");
    assert_eq!(parse_ex_command("42").unwrap(), ExCommand::GotoLine(42));
    assert!(parse_ex_command("nonexistent").is_err());

    // Proofing keybindings `]s`, `[s`, `z=`, `zg`.
    let mut buf = TextBuffer::from_str("teh quick");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();
    assert_eq!(
        feed(&mut engine, &mut buf, &mut layout, "]s"),
        vec![VimEffect::ProofNext]
    );
    assert_eq!(
        feed(&mut engine, &mut buf, &mut layout, "[s"),
        vec![VimEffect::ProofPrev]
    );
    assert_eq!(
        feed(&mut engine, &mut buf, &mut layout, "z="),
        vec![VimEffect::ProofSuggest]
    );
    assert_eq!(
        feed(&mut engine, &mut buf, &mut layout, "zg"),
        vec![VimEffect::ProofAddWord("teh".to_string())]
    );
}

#[test]
fn multibyte_utf8_safety_across_vim_operations() {
    let mut buf = TextBuffer::from_str("café 🌍 naïve\n日本語 テスト");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    feed(&mut engine, &mut buf, &mut layout, "fé");
    assert_eq!(
        buf.slice_bytes(buf.cursor()..buf.next_char_boundary(buf.cursor())),
        "é"
    );
    feed(&mut engine, &mut buf, &mut layout, "f🌍x");
    assert_eq!(buf.text(), "café  naïve\n日本語 テスト");
    feed(&mut engine, &mut buf, &mut layout, "0gUw");
    assert_eq!(buf.text(), "CAFÉ  naïve\n日本語 テスト");
    feed(&mut engine, &mut buf, &mut layout, "jr★");
    assert_eq!(buf.text(), "CAFÉ  naïve\n★本語 テスト");
    // `★` is punctuation and `本語` is word; `0diw` deletes `★`.
    feed(&mut engine, &mut buf, &mut layout, "0diw");
    assert_eq!(buf.text(), "CAFÉ  naïve\n本語 テスト");
}

#[test]
fn empty_buffer_and_command_history_and_nested_counts() {
    // Verify no panics on an empty buffer across common commands.
    let mut buf = TextBuffer::new();
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();
    feed(
        &mut engine,
        &mut buf,
        &mut layout,
        "hjklwbeWB0^$ggG%{}()ddcc<Esc>yyxXDC<Esc>pPJ~u<C-r>.diw/foo<CR>nN*#",
    );
    assert_eq!(buf.text(), "");
    assert_eq!(engine.mode(), VimMode::Normal);

    // Operator count multiplication (`2d2w` deletes 4 words).
    let mut buf = TextBuffer::from_str("one two three four five six");
    feed(&mut engine, &mut buf, &mut layout, "2d2w");
    assert_eq!(buf.text(), "five six");

    // Command-line history (`Up`/`Down`) and `:s` with backreferences.
    let mut buf = TextBuffer::from_str("hello world");
    feed(&mut engine, &mut buf, &mut layout, ":s/(hello)/[\\1]/<CR>");
    assert_eq!(buf.text(), "[hello] world");
    feed(&mut engine, &mut buf, &mut layout, ":<Up><CR>");
    assert_eq!(buf.text(), "[[hello]] world");
}

#[test]
fn normal_mode_checklist_toggle_hotkey_counts_repeat_and_custom_key() {
    let mut buf =
        TextBuffer::from_str("- [ ] First task\n- [x] Second task\n- [X] Third task\nPlain line");
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // Default `m` toggles current line without moving cursor.
    buf.set_cursor(8); // inside "First"
    let effects = feed(&mut engine, &mut buf, &mut layout, "m");
    assert!(effects.contains(&VimEffect::BufferChanged));
    assert_eq!(
        buf.text(),
        "- [x] First task\n- [x] Second task\n- [X] Third task\nPlain line"
    );
    assert_eq!(buf.cursor(), 8);

    // Pressing `m` again toggles back to unchecked.
    feed(&mut engine, &mut buf, &mut layout, "m");
    assert_eq!(
        buf.text(),
        "- [ ] First task\n- [x] Second task\n- [X] Third task\nPlain line"
    );

    // Count `3m` toggles 3 lines in a single undo group (including `[X]` -> `[ ]`).
    feed(&mut engine, &mut buf, &mut layout, "3m");
    assert_eq!(
        buf.text(),
        "- [x] First task\n- [ ] Second task\n- [ ] Third task\nPlain line"
    );
    feed(&mut engine, &mut buf, &mut layout, "u");
    assert_eq!(
        buf.text(),
        "- [ ] First task\n- [x] Second task\n- [X] Third task\nPlain line"
    );

    // Dot-repeat `.` repeats the toggle on another line.
    feed(&mut engine, &mut buf, &mut layout, "m");
    assert!(buf.text().starts_with("- [x] First task"));
    feed(&mut engine, &mut buf, &mut layout, "j.");
    assert_eq!(
        buf.text(),
        "- [x] First task\n- [ ] Second task\n- [X] Third task\nPlain line"
    );

    // Non-checklist line is a no-op.
    let effects = feed(&mut engine, &mut buf, &mut layout, "2jm");
    assert!(!effects.contains(&VimEffect::BufferChanged));

    // Prefixes like `rm` and `fm` still take precedence over the checklist hotkey.
    let mut buf2 = TextBuffer::from_str("- [ ] alpha m");
    feed(&mut engine, &mut buf2, &mut layout, "0fm");
    assert_eq!(buf2.cursor(), 12);
    feed(&mut engine, &mut buf2, &mut layout, "0rm");
    assert_eq!(buf2.text(), "m [ ] alpha m");

    // Configurable custom hotkey (`t`) overrides Normal `t`, while `m` becomes a no-op.
    let mut buf3 = TextBuffer::from_str("- [ ] Custom key");
    let mut custom_engine = VimEngine::new(VimConfig {
        checklist_toggle_key: Some('t'),
        ..VimConfig::default()
    });
    feed(&mut custom_engine, &mut buf3, &mut layout, "m");
    assert_eq!(buf3.text(), "- [ ] Custom key");
    feed(&mut custom_engine, &mut buf3, &mut layout, "t");
    assert_eq!(buf3.text(), "- [x] Custom key");

    // Disabled hotkey (`None`) makes `m` a no-op.
    let mut disabled_engine = VimEngine::new(VimConfig {
        checklist_toggle_key: None,
        ..VimConfig::default()
    });
    feed(&mut disabled_engine, &mut buf3, &mut layout, "m");
    assert_eq!(buf3.text(), "- [x] Custom key");
}

#[test]
fn unnamed_register_syncs_natively_with_system_clipboard_and_can_be_disabled() {
    let mut engine = VimEngine::default();
    let mut layout = LogicalMotionLayout::new();

    // Default (`sync_system_clipboard: true`): plain `yiw` emits WriteClipboard.
    let mut buf = TextBuffer::from_str("hello world");
    let eff = feed(&mut engine, &mut buf, &mut layout, "yiw");
    assert!(eff.contains(&VimEffect::WriteClipboard("hello".to_string())));

    // Plain `yy` emits linewise text to system clipboard, and `p` with the same
    // system clipboard preserves linewise paste semantics.
    let mut buf = TextBuffer::from_str("first\nsecond");
    let eff = feed(&mut engine, &mut buf, &mut layout, "yy");
    assert!(eff.contains(&VimEffect::WriteClipboard("first\n".to_string())));
    feed_with_clipboard(&mut engine, &mut buf, &mut layout, "p", Some("first\n"));
    assert_eq!(buf.text(), "first\nfirst\nsecond");

    // Plain `p` reads external macOS / Alfred clipboard text when it differs from mirror.
    let mut buf = TextBuffer::from_str("prefix ");
    buf.set_cursor(6);
    feed_with_clipboard(&mut engine, &mut buf, &mut layout, "p", Some("from-alfred"));
    assert_eq!(buf.text(), "prefix from-alfred");

    // Plain `dd` also syncs so `dd` + `p` stays consistent with system clipboard.
    let mut buf = TextBuffer::from_str("alpha\nbeta");
    let eff = feed(&mut engine, &mut buf, &mut layout, "dd");
    assert!(eff.contains(&VimEffect::WriteClipboard("alpha\n".to_string())));

    // Black-hole `_` and named `a` registers do NOT overwrite system clipboard.
    let mut buf = TextBuffer::from_str("keep me\nremove me");
    let eff = feed(&mut engine, &mut buf, &mut layout, "\"_dd");
    assert!(
        !eff.iter()
            .any(|e| matches!(e, VimEffect::WriteClipboard(_)))
    );
    let eff = feed(&mut engine, &mut buf, &mut layout, "\"ayiw");
    assert!(
        !eff.iter()
            .any(|e| matches!(e, VimEffect::WriteClipboard(_)))
    );

    // Visual `P` pastes from system clipboard without overwriting it.
    let mut buf = TextBuffer::from_str("old word");
    let eff = feed_with_clipboard(&mut engine, &mut buf, &mut layout, "viwP", Some("NEW"));
    assert_eq!(buf.text(), "NEW word");
    assert!(
        !eff.iter()
            .any(|e| matches!(e, VimEffect::WriteClipboard(_)))
    );

    // When `sync_system_clipboard: false`, plain `yiw` and `p` stay isolated from system clipboard.
    let mut isolated = VimEngine::new(VimConfig {
        sync_system_clipboard: false,
        ..VimConfig::default()
    });
    let mut buf = TextBuffer::from_str("local text");
    let eff = feed(&mut isolated, &mut buf, &mut layout, "yiw");
    assert!(
        !eff.iter()
            .any(|e| matches!(e, VimEffect::WriteClipboard(_)))
    );
    buf.set_cursor(9);
    feed_with_clipboard(&mut isolated, &mut buf, &mut layout, "p", Some("EXTERNAL"));
    assert_eq!(buf.text(), "local textlocal");
}

#[test]
fn ex_command_suggestions_and_tab_autocomplete_cycle_verbs_args_and_ranges() {
    let mut engine = VimEngine::default();
    engine.set_ex_completion_context(ExCompletionContext {
        themes: vec![
            "One Dark".to_string(),
            "One Light".to_string(),
            "Bamboo".to_string(),
        ],
        vaults: vec!["Notes".to_string(), "Journal".to_string()],
    });
    let mut buf = TextBuffer::from_str("hello world\nsecond line");
    let mut layout = LogicalMotionLayout::new();

    // Typing `:th` suggests `theme` first; Tab completes it; Space shows available themes.
    feed(&mut engine, &mut buf, &mut layout, ":th");
    match engine.overlay_snapshot() {
        Some(OverlaySnapshot::CommandLine {
            suggestions,
            selected_suggestion,
            ..
        }) => {
            assert_eq!(suggestions[0].label, "theme");
            assert_eq!(selected_suggestion, None);
        }
        other => panic!("expected CommandLine snapshot, got {other:?}"),
    }

    // Tab accepts `theme`.
    engine.handle_key(KeyInput::key(KeyCode::Tab), &mut buf, &mut layout, None);
    match engine.overlay_snapshot() {
        Some(OverlaySnapshot::CommandLine {
            text,
            selected_suggestion,
            ..
        }) => {
            assert_eq!(text, "theme");
            assert_eq!(selected_suggestion, Some(0));
        }
        other => panic!("expected CommandLine snapshot, got {other:?}"),
    }

    // Space starts dynamic theme argument suggestions; Tab cycles forward, Shift+Tab backward.
    engine.handle_key(KeyInput::char(' '), &mut buf, &mut layout, None);
    engine.handle_key(KeyInput::key(KeyCode::Tab), &mut buf, &mut layout, None);
    assert!(matches!(
        engine.overlay_snapshot(),
        Some(OverlaySnapshot::CommandLine { ref text, selected_suggestion: Some(0), .. })
            if text == "theme One Dark"
    ));

    engine.handle_key(KeyInput::key(KeyCode::Tab), &mut buf, &mut layout, None);
    assert!(matches!(
        engine.overlay_snapshot(),
        Some(OverlaySnapshot::CommandLine { ref text, selected_suggestion: Some(1), .. })
            if text == "theme One Light"
    ));

    // Shift+Tab cycles back to index 0 (`One Dark`).
    engine.handle_key(
        KeyInput::new(
            KeyCode::Tab,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        ),
        &mut buf,
        &mut layout,
        None,
    );
    assert!(matches!(
        engine.overlay_snapshot(),
        Some(OverlaySnapshot::CommandLine { ref text, selected_suggestion: Some(0), .. })
            if text == "theme One Dark"
    ));

    // Ctrl+E cancels completion back to `"theme "`.
    engine.handle_key(KeyInput::ctrl('e'), &mut buf, &mut layout, None);
    assert!(matches!(
        engine.overlay_snapshot(),
        Some(OverlaySnapshot::CommandLine { ref text, selected_suggestion: None, .. })
            if text == "theme "
    ));

    // Type `bam` + Tab + Enter executes `ExCommand::Theme(Some("Bamboo"))`.
    feed(&mut engine, &mut buf, &mut layout, "bam");
    engine.handle_key(KeyInput::key(KeyCode::Tab), &mut buf, &mut layout, None);
    let eff = engine.handle_key(KeyInput::enter(), &mut buf, &mut layout, None);
    assert!(eff.contains(&VimEffect::ExecuteEx(ExCommand::Theme(Some(
        "Bamboo".to_string()
    )))));

    // Visual range `'<,'>` prioritizes range-aware commands and preserves the prefix.
    let ctx = ExCompletionContext {
        themes: vec!["One Dark".to_string()],
        vaults: vec!["Notes".to_string()],
    };
    let visual_suggestions = suggest_ex_commands("'<,'>", &ctx);
    assert!(
        matches!(
            visual_suggestions[0].label.as_str(),
            "comment" | "snapshot" | "s"
        ),
        "expected range-preferred command first, got {:?}",
        visual_suggestions[0]
    );
    assert!(visual_suggestions[0].completion.starts_with("'<,'>"));

    // Alias matching (`:lib` -> `library`, `:pref` -> `settings`, `:nohl` -> `noh`).
    assert_eq!(suggest_ex_commands("lib", &ctx)[0].label, "library");
    assert_eq!(suggest_ex_commands("pref", &ctx)[0].label, "settings");
    assert_eq!(suggest_ex_commands("nohl", &ctx)[0].label, "noh");
    assert_eq!(suggest_ex_commands("onb", &ctx)[0].label, "onboarding");
    assert_eq!(suggest_ex_commands("new-n", &ctx)[0].label, "new-note");
    assert_eq!(suggest_ex_commands("new-f", &ctx)[0].label, "new-folder");
    assert_eq!(suggest_ex_commands("mkdir", &ctx)[0].label, "new-folder");
    assert_eq!(suggest_ex_commands("ren", &ctx)[0].label, "rename");
    assert_eq!(suggest_ex_commands("del", &ctx)[0].label, "trash");
    assert_eq!(suggest_ex_commands("tra", &ctx)[0].label, "trash");

    // Static argument suggestions (`:focus `, `:render `, `:vault `).
    let focus_args: Vec<_> = suggest_ex_commands("focus ", &ctx)
        .into_iter()
        .map(|s| s.label)
        .collect();
    assert_eq!(focus_args, vec!["off", "sentence", "paragraph"]);
    let render_args: Vec<_> = suggest_ex_commands("render ", &ctx)
        .into_iter()
        .map(|s| s.label)
        .collect();
    assert_eq!(render_args, vec!["toggle", "on", "off"]);
    let vault_args: Vec<_> = suggest_ex_commands("vault n", &ctx)
        .into_iter()
        .map(|s| s.completion)
        .collect();
    assert_eq!(vault_args, vec!["vault Notes"]);

    // Numeric line jump and active `:s/a/b` produce no command completions.
    assert!(suggest_ex_commands("42", &ctx).is_empty());
    assert!(suggest_ex_commands("%s/foo/bar/g", &ctx).is_empty());
}

#[test]
fn has_pending_input_tracks_counts_operators_prefixes_and_clears() {
    let mut buf = TextBuffer::from_str("hello world\nsecond line");
    let mut engine = VimEngine::new(VimConfig::default());
    let mut layout = LogicalMotionLayout::default();

    assert!(!engine.has_pending_input());

    // Count prefix
    feed(&mut engine, &mut buf, &mut layout, "3");
    assert!(engine.has_pending_input());
    feed(&mut engine, &mut buf, &mut layout, "l");
    assert!(!engine.has_pending_input());

    // Operator-pending (`d`)
    feed(&mut engine, &mut buf, &mut layout, "d");
    assert!(engine.has_pending_input());
    feed(&mut engine, &mut buf, &mut layout, "<Esc>");
    assert!(!engine.has_pending_input());

    // Prefixes (`g`, `z`, `[`, `]`, `f`, `"`)
    for prefix in ["g", "z", "[", "]", "f", "\""] {
        feed(&mut engine, &mut buf, &mut layout, prefix);
        assert!(
            engine.has_pending_input(),
            "expected pending input after prefix '{prefix}'"
        );
        feed(&mut engine, &mut buf, &mut layout, "<Esc>");
        assert!(
            !engine.has_pending_input(),
            "expected pending input cleared by <Esc> after '{prefix}'"
        );
    }
}

#[test]
fn option_hl_and_option_arrows_navigate_by_word_in_normal_visual_and_insert() {
    let mut buf = TextBuffer::from_str("alpha beta gamma");
    let mut engine = VimEngine::new(VimConfig::default());
    let mut layout = LogicalMotionLayout::default();

    // Normal mode: Cmd+l, Option+l, and Option+Right jump to end of word (`e`).
    engine.handle_key(KeyInput::meta_char('l'), &mut buf, &mut layout, None);
    assert_eq!(buf.cursor(), 4); // 'a' at end of "alpha"
    engine.handle_key(
        KeyInput::alt_key(KeyCode::Right),
        &mut buf,
        &mut layout,
        None,
    );
    assert_eq!(buf.cursor(), 9); // 'a' at end of "beta"
    engine.handle_key(KeyInput::alt_char('l'), &mut buf, &mut layout, None);
    assert_eq!(buf.cursor(), 15); // 'a' at end of "gamma"

    // Normal mode: Cmd+h, Option+h, and Option+Left jump backward to start of word (`b`).
    engine.handle_key(KeyInput::meta_char('h'), &mut buf, &mut layout, None);
    assert_eq!(buf.cursor(), 11); // 'g' of "gamma"
    engine.handle_key(
        KeyInput::alt_key(KeyCode::Left),
        &mut buf,
        &mut layout,
        None,
    );
    assert_eq!(buf.cursor(), 6); // 'b' of "beta"
    engine.handle_key(KeyInput::alt_char('h'), &mut buf, &mut layout, None);
    assert_eq!(buf.cursor(), 0); // 'a' of "alpha"

    // Works with counts and operators in Normal mode (`d` + Cmd+l).
    feed(&mut engine, &mut buf, &mut layout, "d");
    assert!(!engine.expects_literal_char());
    engine.handle_key(KeyInput::meta_char('l'), &mut buf, &mut layout, None);
    assert_eq!(buf.text(), " beta gamma");

    // Visual mode: Cmd+l / Option+Right and Cmd+h / Option+Left extend selection by word.
    buf = TextBuffer::from_str("alpha beta gamma");
    buf.set_cursor(0);
    feed(&mut engine, &mut buf, &mut layout, "v");
    engine.handle_key(KeyInput::meta_char('l'), &mut buf, &mut layout, None);
    assert_eq!(engine.selected_text(&buf), "alpha");
    engine.handle_key(
        KeyInput::alt_key(KeyCode::Right),
        &mut buf,
        &mut layout,
        None,
    );
    assert_eq!(engine.selected_text(&buf), "alpha beta");
    engine.handle_key(KeyInput::meta_char('h'), &mut buf, &mut layout, None);
    assert_eq!(engine.selected_text(&buf), "alpha b");
    feed(&mut engine, &mut buf, &mut layout, "<Esc>");

    // Insert mode: Option+Right jumps past end of word; Option+Left jumps to start of word.
    buf = TextBuffer::from_str("alpha beta gamma");
    buf.set_cursor(0);
    feed(&mut engine, &mut buf, &mut layout, "i");
    assert!(engine.expects_literal_char());
    engine.handle_key(
        KeyInput::alt_key(KeyCode::Right),
        &mut buf,
        &mut layout,
        None,
    );
    assert_eq!(buf.cursor(), 5); // "alpha| beta gamma"
    engine.handle_key(
        KeyInput::alt_key(KeyCode::Right),
        &mut buf,
        &mut layout,
        None,
    );
    assert_eq!(buf.cursor(), 10); // "alpha beta| gamma"
    engine.handle_key(
        KeyInput::alt_key(KeyCode::Left),
        &mut buf,
        &mut layout,
        None,
    );
    assert_eq!(buf.cursor(), 6); // "alpha |beta gamma"

    // Insert mode: Option+Shift+Right extends selection to end of word.
    let opt_shift_right = KeyInput::new(
        KeyCode::Right,
        Modifiers {
            ctrl: false,
            shift: true,
            alt: true,
            meta: false,
        },
    );
    engine.handle_key(opt_shift_right, &mut buf, &mut layout, None);
    assert_eq!(buf.selected_text(), "beta");

    // `expects_literal_char` is true during `f`, `r`, and `"` in Normal mode.
    feed(&mut engine, &mut buf, &mut layout, "<Esc>");
    assert!(!engine.expects_literal_char());
    for prefix in ["f", "r", "\""] {
        feed(&mut engine, &mut buf, &mut layout, prefix);
        assert!(engine.expects_literal_char());
        feed(&mut engine, &mut buf, &mut layout, "<Esc>");
    }
}
