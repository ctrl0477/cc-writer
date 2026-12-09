//! Pure-Rust Markdown formatting helpers, table alignment formatter,
//! zero-dependency code syntax tokenizer, and Unicode math/super/subscript
//! renderers for in-editor Live Preview.

use crate::buffer::{Selection, TextBuffer};
use crate::markdown::{MarkdownDocument, OffsetSegment, StyleFlags, TableAlignment};
use std::ops::Range;

// ---------------------------------------------------------------------------
// 1. Unicode Superscript / Subscript & LaTeX Math Pretty-Printing
// ---------------------------------------------------------------------------

/// Map an ASCII character to its Unicode superscript equivalent, if one exists.
pub fn superscript_char(ch: char) -> Option<char> {
    match ch {
        '0' => Some('⁰'),
        '1' => Some('¹'),
        '2' => Some('²'),
        '3' => Some('³'),
        '4' => Some('⁴'),
        '5' => Some('⁵'),
        '6' => Some('⁶'),
        '7' => Some('⁷'),
        '8' => Some('⁸'),
        '9' => Some('⁹'),
        '+' => Some('⁺'),
        '-' => Some('⁻'),
        '=' => Some('⁼'),
        '(' => Some('⁽'),
        ')' => Some('⁾'),
        'a' => Some('ᵃ'),
        'b' => Some('ᵇ'),
        'c' => Some('ᶜ'),
        'd' => Some('ᵈ'),
        'e' => Some('ᵉ'),
        'f' => Some('ᶠ'),
        'g' => Some('ᵍ'),
        'h' => Some('ʰ'),
        'i' => Some('ⁱ'),
        'j' => Some('ʲ'),
        'k' => Some('ᵏ'),
        'l' => Some('ˡ'),
        'm' => Some('ᵐ'),
        'n' => Some('ⁿ'),
        'o' => Some('ᵒ'),
        'p' => Some('ᵖ'),
        'r' => Some('ʳ'),
        's' => Some('ˢ'),
        't' => Some('ᵗ'),
        'u' => Some('ᵘ'),
        'v' => Some('ᵛ'),
        'w' => Some('ʷ'),
        'x' => Some('ˣ'),
        'y' => Some('ʸ'),
        'z' => Some('ᶻ'),
        _ => None,
    }
}

/// Map an ASCII character to its Unicode subscript equivalent, if one exists.
pub fn subscript_char(ch: char) -> Option<char> {
    match ch {
        '0' => Some('₀'),
        '1' => Some('₁'),
        '2' => Some('₂'),
        '3' => Some('₃'),
        '4' => Some('₄'),
        '5' => Some('₅'),
        '6' => Some('₆'),
        '7' => Some('₇'),
        '8' => Some('₈'),
        '9' => Some('₉'),
        '+' => Some('₊'),
        '-' => Some('₋'),
        '=' => Some('₌'),
        '(' => Some('₍'),
        ')' => Some('₎'),
        'a' => Some('ₐ'),
        'e' => Some('ₑ'),
        'h' => Some('ₕ'),
        'i' => Some('ᵢ'),
        'j' => Some('ⱼ'),
        'k' => Some('ₖ'),
        'l' => Some('ₗ'),
        'm' => Some('ₘ'),
        'n' => Some('ₙ'),
        'o' => Some('ₒ'),
        'p' => Some('ₚ'),
        'r' => Some('ᵣ'),
        's' => Some('ₛ'),
        't' => Some('ₜ'),
        'u' => Some('ᵤ'),
        'v' => Some('ᵥ'),
        'x' => Some('ₓ'),
        _ => None,
    }
}

/// Convert a string slice to Unicode superscripts where supported, preserving
/// unmapped characters verbatim and emitting accurate [`OffsetSegment`] entries.
pub fn push_unicode_script(
    raw: &str,
    raw_base: usize,
    superscript: bool,
    display_text: &mut String,
    segments: &mut Vec<OffsetSegment>,
) {
    let mut byte_pos = 0usize;
    for ch in raw.chars() {
        let ch_len = ch.len_utf8();
        let mapped = if superscript {
            superscript_char(ch).unwrap_or(ch)
        } else {
            subscript_char(ch).unwrap_or(ch)
        };
        let d_start = display_text.len();
        display_text.push(mapped);
        let d_end = display_text.len();
        segments.push(OffsetSegment {
            raw_start: raw_base + byte_pos,
            raw_end: raw_base + byte_pos + ch_len,
            display_start: d_start,
            display_end: d_end,
        });
        byte_pos += ch_len;
    }
}

/// Convert a footnote label (e.g. `"1"`, `"note"`) into a compact superscript badge.
pub fn format_footnote_badge(label: &str) -> String {
    let mut out = String::with_capacity(label.len() + 2);
    if !label.is_empty() && label.chars().all(|c| superscript_char(c).is_some()) {
        for c in label.chars() {
            out.push(superscript_char(c).unwrap_or(c));
        }
    } else {
        out.push('[');
        out.push_str(label);
        out.push(']');
    }
    out
}

/// Lookup common LaTeX math symbol commands to crisp Unicode glyphs for Rendered Mode.
fn latex_symbol(cmd: &str) -> Option<&'static str> {
    match cmd {
        // Greek lowercase
        "alpha" => Some("α"),
        "beta" => Some("β"),
        "gamma" => Some("γ"),
        "delta" => Some("δ"),
        "epsilon" | "varepsilon" => Some("ε"),
        "zeta" => Some("ζ"),
        "eta" => Some("η"),
        "theta" | "vartheta" => Some("θ"),
        "iota" => Some("ι"),
        "kappa" => Some("κ"),
        "lambda" => Some("λ"),
        "mu" => Some("μ"),
        "nu" => Some("ν"),
        "xi" => Some("ξ"),
        "pi" | "varpi" => Some("π"),
        "rho" | "varrho" => Some("ρ"),
        "sigma" | "varsigma" => Some("σ"),
        "tau" => Some("τ"),
        "upsilon" => Some("υ"),
        "phi" | "varphi" => Some("φ"),
        "chi" => Some("χ"),
        "psi" => Some("ψ"),
        "omega" => Some("ω"),
        // Greek uppercase
        "Gamma" => Some("Γ"),
        "Delta" => Some("Δ"),
        "Theta" => Some("Θ"),
        "Lambda" => Some("Λ"),
        "Xi" => Some("Ξ"),
        "Pi" => Some("Π"),
        "Sigma" => Some("Σ"),
        "Upsilon" => Some("Υ"),
        "Phi" => Some("Φ"),
        "Psi" => Some("Ψ"),
        "Omega" => Some("Ω"),
        // Operators & calculus
        "sum" => Some("∑"),
        "prod" => Some("∏"),
        "int" => Some("∫"),
        "iint" => Some("∬"),
        "oint" => Some("∮"),
        "infty" => Some("∞"),
        "partial" => Some("∂"),
        "nabla" => Some("∇"),
        "sqrt" => Some("√"),
        "pm" => Some("±"),
        "mp" => Some("∓"),
        "times" => Some("×"),
        "div" => Some("÷"),
        "cdot" => Some("·"),
        "circ" => Some("∘"),
        "star" => Some("⋆"),
        "oplus" => Some("⊕"),
        "otimes" => Some("⊗"),
        // Relations
        "leq" | "le" => Some("≤"),
        "geq" | "ge" => Some("≥"),
        "neq" | "ne" => Some("≠"),
        "approx" => Some("≈"),
        "equiv" => Some("≡"),
        "sim" => Some("∼"),
        "simeq" => Some("≃"),
        "cong" => Some("≅"),
        "propto" => Some("∝"),
        "ll" => Some("≪"),
        "gg" => Some("≫"),
        // Sets & logic
        "in" => Some("∈"),
        "notin" => Some("∉"),
        "subset" => Some("⊂"),
        "subseteq" => Some("⊆"),
        "supset" => Some("⊃"),
        "supseteq" => Some("⊇"),
        "cup" => Some("∪"),
        "cap" => Some("∩"),
        "emptyset" | "varnothing" => Some("∅"),
        "forall" => Some("∀"),
        "exists" => Some("∃"),
        "neg" | "lnot" => Some("¬"),
        "land" | "wedge" => Some("∧"),
        "lor" | "vee" => Some("∨"),
        // Arrows
        "to" | "rightarrow" => Some("→"),
        "leftarrow" | "gets" => Some("←"),
        "leftrightarrow" => Some("↔"),
        "Rightarrow" | "implies" => Some("⇒"),
        "Leftarrow" => Some("⇐"),
        "Leftrightarrow" | "iff" => Some("⇔"),
        "mapsto" => Some("↦"),
        "uparrow" => Some("↑"),
        "downarrow" => Some("↓"),
        // Misc
        "dots" | "ldots" => Some("…"),
        "cdots" => Some("⋯"),
        "vdots" => Some("⋮"),
        "ddots" => Some("⋱"),
        "degree" => Some("°"),
        "angle" => Some("∠"),
        "perp" => Some("⊥"),
        "parallel" => Some("∥"),
        "therefore" => Some("∴"),
        "because" => Some("∵"),
        "langle" => Some("⟨"),
        "rangle" => Some("⟩"),
        "lceil" => Some("⌈"),
        "rceil" => Some("⌉"),
        "lfloor" => Some("⌊"),
        "rfloor" => Some("⌋"),
        "quad" => Some("  "),
        "qquad" => Some("    "),
        _ => None,
    }
}

/// Pretty-print a raw LaTeX math slice into Unicode math text, appending to
/// `display_text` and recording exact [`OffsetSegment`] mappings for click-to-edit.
pub fn push_pretty_latex_math(
    raw: &str,
    raw_base: usize,
    display_text: &mut String,
    segments: &mut Vec<OffsetSegment>,
) {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        // 1. LaTeX command `\name`
        if bytes[i] == b'\\' && i + 1 < len {
            let next = bytes[i + 1];
            if next.is_ascii_alphabetic() {
                let mut j = i + 1;
                while j < len && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let cmd = &raw[i + 1..j];
                if let Some(sym) = latex_symbol(cmd) {
                    let consume_end = j;
                    let d_start = display_text.len();
                    display_text.push_str(sym);
                    let d_end = display_text.len();
                    segments.push(OffsetSegment {
                        raw_start: raw_base + i,
                        raw_end: raw_base + consume_end,
                        display_start: d_start,
                        display_end: d_end,
                    });
                    i = consume_end;
                    continue;
                }
            } else if matches!(next, b',' | b';' | b':' | b' ' | b'!') {
                // Thin/medium math spacing commands.
                let replacement = if next == b'!' { "" } else { " " };
                let d_start = display_text.len();
                display_text.push_str(replacement);
                let d_end = display_text.len();
                if d_end > d_start {
                    segments.push(OffsetSegment {
                        raw_start: raw_base + i,
                        raw_end: raw_base + i + 2,
                        display_start: d_start,
                        display_end: d_end,
                    });
                }
                i += 2;
                continue;
            }
        }

        // 2. Superscript `^x` or `^{...}` and Subscript `_x` or `_{...}`
        if (bytes[i] == b'^' || bytes[i] == b'_') && i + 1 < len {
            let is_sup = bytes[i] == b'^';
            if bytes[i + 1] == b'{' {
                if let Some(rel_close) = raw[i + 2..].find('}') {
                    let inner = &raw[i + 2..i + 2 + rel_close];
                    if !inner.is_empty()
                        && inner.chars().all(|c| {
                            if is_sup {
                                superscript_char(c).is_some()
                            } else {
                                subscript_char(c).is_some()
                            }
                        })
                    {
                        let d_start = display_text.len();
                        for c in inner.chars() {
                            let mapped = if is_sup {
                                superscript_char(c).unwrap_or(c)
                            } else {
                                subscript_char(c).unwrap_or(c)
                            };
                            display_text.push(mapped);
                        }
                        let d_end = display_text.len();
                        let end_pos = i + 2 + rel_close + 1;
                        segments.push(OffsetSegment {
                            raw_start: raw_base + i,
                            raw_end: raw_base + end_pos,
                            display_start: d_start,
                            display_end: d_end,
                        });
                        i = end_pos;
                        continue;
                    }
                }
            } else {
                let next_ch = raw[i + 1..].chars().next().unwrap();
                let mapped = if is_sup {
                    superscript_char(next_ch)
                } else {
                    subscript_char(next_ch)
                };
                if let Some(m) = mapped {
                    let d_start = display_text.len();
                    display_text.push(m);
                    let d_end = display_text.len();
                    let end_pos = i + 1 + next_ch.len_utf8();
                    segments.push(OffsetSegment {
                        raw_start: raw_base + i,
                        raw_end: raw_base + end_pos,
                        display_start: d_start,
                        display_end: d_end,
                    });
                    i = end_pos;
                    continue;
                }
            }
        }

        // 3. Regular UTF-8 character passthrough.
        let ch = raw[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        let d_start = display_text.len();
        display_text.push(ch);
        let d_end = display_text.len();
        segments.push(OffsetSegment {
            raw_start: raw_base + i,
            raw_end: raw_base + i + ch_len,
            display_start: d_start,
            display_end: d_end,
        });
        i += ch_len;
    }
}

// ---------------------------------------------------------------------------
// 2. Lightweight Zero-Dependency Code Block Syntax Tokenizer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeLang {
    Rust,
    JsTs,
    Python,
    Shell,
    CStyle,
    Go,
    Sql,
    Json,
    TomlYaml,
    Css,
    Html,
    Unknown,
}

fn classify_code_lang(lang: Option<&str>) -> CodeLang {
    let Some(raw) = lang else {
        return CodeLang::Unknown;
    };
    match raw.to_ascii_lowercase().as_str() {
        "rs" | "rust" => CodeLang::Rust,
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" => CodeLang::JsTs,
        "py" | "python" => CodeLang::Python,
        "sh" | "bash" | "zsh" | "shell" => CodeLang::Shell,
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "c++" | "java" | "swift" | "kotlin" | "cs" => {
            CodeLang::CStyle
        }
        "go" | "golang" => CodeLang::Go,
        "sql" => CodeLang::Sql,
        "json" | "jsonc" => CodeLang::Json,
        "toml" | "yaml" | "yml" => CodeLang::TomlYaml,
        "css" | "scss" => CodeLang::Css,
        "html" | "xml" | "svg" => CodeLang::Html,
        _ => CodeLang::Unknown,
    }
}

fn is_keyword(lang: CodeLang, word: &str) -> bool {
    match lang {
        CodeLang::Rust => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "const"
                | "static"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "type"
                | "where"
                | "use"
                | "mod"
                | "crate"
                | "super"
                | "self"
                | "Self"
                | "if"
                | "else"
                | "match"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "break"
                | "continue"
                | "return"
                | "async"
                | "await"
                | "move"
                | "ref"
                | "as"
                | "unsafe"
                | "extern"
                | "true"
                | "false"
                | "Some"
                | "None"
                | "Ok"
                | "Err"
        ),
        CodeLang::JsTs => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "do"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "class"
                | "extends"
                | "new"
                | "this"
                | "import"
                | "export"
                | "from"
                | "default"
                | "async"
                | "await"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "typeof"
                | "instanceof"
                | "interface"
                | "type"
                | "enum"
                | "true"
                | "false"
                | "null"
                | "undefined"
        ),
        CodeLang::Python => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "break"
                | "continue"
                | "pass"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "lambda"
                | "yield"
                | "async"
                | "await"
                | "and"
                | "or"
                | "not"
                | "is"
                | "True"
                | "False"
                | "None"
                | "self"
        ),
        CodeLang::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "function"
                | "local"
                | "export"
                | "return"
                | "exit"
                | "echo"
                | "true"
                | "false"
        ),
        CodeLang::CStyle => matches!(
            word,
            "if" | "else"
                | "for"
                | "while"
                | "do"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "return"
                | "struct"
                | "enum"
                | "class"
                | "public"
                | "private"
                | "protected"
                | "static"
                | "const"
                | "void"
                | "int"
                | "char"
                | "float"
                | "double"
                | "bool"
                | "auto"
                | "new"
                | "delete"
                | "include"
                | "define"
                | "true"
                | "false"
                | "null"
                | "nullptr"
                | "nil"
                | "func"
                | "let"
                | "var"
        ),
        CodeLang::Go => matches!(
            word,
            "func"
                | "package"
                | "import"
                | "var"
                | "const"
                | "type"
                | "struct"
                | "interface"
                | "map"
                | "chan"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "default"
                | "break"
                | "continue"
                | "return"
                | "go"
                | "defer"
                | "select"
                | "true"
                | "false"
                | "nil"
        ),
        CodeLang::Sql => {
            let upper = word.to_ascii_uppercase();
            matches!(
                upper.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "OUTER"
                    | "ON"
                    | "GROUP"
                    | "BY"
                    | "ORDER"
                    | "ASC"
                    | "DESC"
                    | "LIMIT"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "DROP"
                    | "ALTER"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "AS"
                    | "DISTINCT"
                    | "IN"
                    | "IS"
                    | "TRUE"
                    | "FALSE"
            )
        }
        CodeLang::Json | CodeLang::TomlYaml => matches!(word, "true" | "false" | "null" | "nil"),
        CodeLang::Css | CodeLang::Html | CodeLang::Unknown => false,
    }
}

/// Emit lightweight syntax-highlighting spans for a single code block body line.
/// `line_doc_start` is the document byte offset of the start of `line`.
pub fn tokenize_code_line(
    line: &str,
    line_doc_start: usize,
    lang: Option<&str>,
    out_spans: &mut Vec<(Range<usize>, StyleFlags)>,
) {
    let kind = classify_code_lang(lang);
    if kind == CodeLang::Unknown || line.is_empty() {
        return;
    }

    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    let hash_comment = matches!(
        kind,
        CodeLang::Python | CodeLang::Shell | CodeLang::TomlYaml
    );
    let slash_comment = matches!(
        kind,
        CodeLang::Rust | CodeLang::JsTs | CodeLang::CStyle | CodeLang::Go | CodeLang::Css
    );
    let dash_comment = kind == CodeLang::Sql;

    while i < len {
        let b = bytes[i];

        // 1. Line comments
        if (hash_comment && b == b'#')
            || (slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
            || (dash_comment && b == b'-' && i + 1 < len && bytes[i + 1] == b'-')
        {
            out_spans.push((
                (line_doc_start + i)..(line_doc_start + len),
                StyleFlags::CODE_COMMENT,
            ));
            return;
        }

        // 2. Single-line block comments `/* ... */`
        if slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            let end = if i + 1 < len { i + 2 } else { len };
            out_spans.push((
                (line_doc_start + start)..(line_doc_start + end),
                StyleFlags::CODE_COMMENT,
            ));
            i = end;
            continue;
        }

        // 3. String literals (`"..."`, `'...'`, `` `...` ``)
        if b == b'"'
            || (b == b'\'' && kind != CodeLang::Rust)
            || (b == b'`' && kind == CodeLang::JsTs)
        {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out_spans.push((
                (line_doc_start + start)..(line_doc_start + i),
                StyleFlags::CODE_STRING,
            ));
            continue;
        }

        // 4. Rust char literal `'x'` (avoid lifetime `'a` / `'static`)
        if b == b'\'' && kind == CodeLang::Rust {
            let start = i;
            if i + 2 < len && bytes[i + 1] == b'\\' && i + 3 < len && bytes[i + 3] == b'\'' {
                out_spans.push((
                    (line_doc_start + start)..(line_doc_start + i + 4),
                    StyleFlags::CODE_STRING,
                ));
                i += 4;
                continue;
            } else if i + 2 < len && bytes[i + 1] != b'\'' && bytes[i + 2] == b'\'' {
                out_spans.push((
                    (line_doc_start + start)..(line_doc_start + i + 3),
                    StyleFlags::CODE_STRING,
                ));
                i += 3;
                continue;
            }
        }

        // 5. Numeric literals
        if b.is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            out_spans.push((
                (line_doc_start + start)..(line_doc_start + i),
                StyleFlags::CODE_NUMBER,
            ));
            continue;
        }

        // 6. Identifiers & keywords
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            if is_keyword(kind, word) {
                out_spans.push((
                    (line_doc_start + start)..(line_doc_start + i),
                    StyleFlags::CODE_KEYWORD,
                ));
            }
            continue;
        }

        i += 1;
    }
}

// ---------------------------------------------------------------------------
// 3. Markdown Editing & Formatting Helpers (Pure Rust on TextBuffer)
// ---------------------------------------------------------------------------

/// Block-level Markdown template that can be inserted at the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownBlockTemplate {
    HorizontalRule,
    CodeBlock,
    CalloutNote,
    Table,
    MathBlock,
    Footnote,
}

/// Toggle an inline Markdown delimiter (`**`, `*`, `~~`, `==`, `` ` ``, `$`, `^`, `~`)
/// around the active selection, or around the word under the cursor if no selection is active,
/// or insert an empty paired delimiter with the cursor centered inside.
///
/// Returns `true` if the buffer was modified.
pub fn toggle_inline_format(buffer: &mut TextBuffer, delim: &str) -> bool {
    if delim.is_empty() {
        return false;
    }
    let dlen = delim.len();
    let sel = buffer.selection().range();

    let target = if !sel.is_empty() {
        sel
    } else if let Some(word) = word_range_at_cursor(buffer) {
        word
    } else {
        let pos = buffer.cursor();
        let paired = format!("{delim}{delim}");
        buffer.replace_range(pos..pos, &paired);
        buffer.set_cursor(pos + dlen);
        return true;
    };

    let text_len = buffer.len_bytes();
    let selected_text = buffer.slice_bytes(target.clone());

    // Case A: The selection itself starts and ends with `delim` -> unwrap inside selection.
    if selected_text.len() >= dlen * 2
        && selected_text.starts_with(delim)
        && selected_text.ends_with(delim)
    {
        let inner = selected_text[dlen..selected_text.len() - dlen].to_string();
        let new_end = target.start + inner.len();
        buffer.replace_range(target.clone(), &inner);
        buffer.set_selection(Selection::new(target.start, new_end));
        return true;
    }

    // Case B: The delimiters sit immediately outside `target` -> unwrap surrounding delimiters.
    if target.start >= dlen && target.end + dlen <= text_len {
        let before = buffer.slice_bytes((target.start - dlen)..target.start);
        let after = buffer.slice_bytes(target.end..(target.end + dlen));
        if before == delim && after == delim {
            let outer = (target.start - dlen)..(target.end + dlen);
            let new_start = target.start - dlen;
            let new_end = new_start + selected_text.len();
            buffer.replace_range(outer, &selected_text);
            buffer.set_selection(Selection::new(new_start, new_end));
            return true;
        }
    }

    // Case C: Wrap `target` with `delim` ... `delim`.
    let wrapped = format!("{delim}{selected_text}{delim}");
    let inner_start = target.start + dlen;
    let inner_end = inner_start + selected_text.len();
    buffer.replace_range(target, &wrapped);
    buffer.set_selection(Selection::new(inner_start, inner_end));
    true
}

/// Wrap the active selection (or word under cursor) in a Markdown link `[text](url)`,
/// selecting `url` so the user can immediately paste or type the destination.
pub fn insert_or_wrap_link(buffer: &mut TextBuffer) -> bool {
    let sel = buffer.selection().range();
    let target = if !sel.is_empty() {
        sel
    } else if let Some(word) = word_range_at_cursor(buffer) {
        word
    } else {
        let pos = buffer.cursor();
        buffer.replace_range(pos..pos, "[](url)");
        buffer.set_cursor(pos + 1);
        return true;
    };

    let label = buffer.slice_bytes(target.clone());
    let replacement = format!("[{label}](url)");
    let url_start = target.start + 1 + label.len() + 2;
    let url_end = url_start + 3;
    buffer.replace_range(target, &replacement);
    buffer.set_selection(Selection::new(url_start, url_end));
    true
}

/// Set or toggle an ATX heading level (`1..=6`, or `0` to clear heading markers)
/// on all lines touched by the cursor or selection.
pub fn set_heading_level(buffer: &mut TextBuffer, level: u8) -> bool {
    let level = level.min(6);
    let (start_line, end_line) = selected_line_bounds(buffer);
    let block_start = buffer.line_to_byte(start_line);
    let block_end = buffer.line_content_byte_range(end_line).end;

    let mut out_lines = Vec::with_capacity(end_line - start_line + 1);
    let mut changed = false;

    for line_idx in start_line..=end_line {
        let line = buffer.line_text(line_idx);
        let trimmed = line.trim_start_matches(' ');
        let existing_hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        let has_atx = (1..=6).contains(&existing_hashes)
            && trimmed
                .as_bytes()
                .get(existing_hashes)
                .is_none_or(|&b| b == b' ' || b == b'\t');

        let stripped = if has_atx {
            let rest = &trimmed[existing_hashes..];
            rest.strip_prefix(' ')
                .or_else(|| rest.strip_prefix('\t'))
                .unwrap_or(rest)
        } else {
            line.as_str()
        };

        let new_line = if level == 0 || (has_atx && existing_hashes == level as usize) {
            stripped.to_string()
        } else {
            let hashes = "#".repeat(level as usize);
            if stripped.is_empty() {
                format!("{hashes} ")
            } else {
                format!("{hashes} {stripped}")
            }
        };

        if new_line != line {
            changed = true;
        }
        out_lines.push(new_line);
    }

    if !changed {
        return false;
    }

    let replacement = out_lines.join("\n");
    let new_cursor = block_start + replacement.len();
    buffer.replace_range(block_start..block_end, &replacement);
    buffer.set_cursor(new_cursor);
    true
}

/// Toggle a line prefix (`"> "`, `"- "`, `"- [ ] "`) across all lines touched by
/// the cursor or selection. If every non-empty line already starts with `prefix`,
/// removes it; otherwise prepends it.
pub fn toggle_line_prefix(buffer: &mut TextBuffer, prefix: &str) -> bool {
    let (start_line, end_line) = selected_line_bounds(buffer);
    let block_start = buffer.line_to_byte(start_line);
    let block_end = buffer.line_content_byte_range(end_line).end;

    let lines: Vec<String> = (start_line..=end_line)
        .map(|i| buffer.line_text(i))
        .collect();

    let all_have_prefix = lines.iter().all(|line| {
        let trimmed = line.trim_start_matches([' ', '\t']);
        trimmed.is_empty() || trimmed.starts_with(prefix)
    });

    let mut out_lines = Vec::with_capacity(lines.len());
    for line in &lines {
        let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
        let (indent, rest) = line.split_at(indent_len);
        if all_have_prefix {
            if let Some(stripped) = rest.strip_prefix(prefix) {
                out_lines.push(format!("{indent}{stripped}"));
            } else {
                out_lines.push(line.clone());
            }
        } else {
            out_lines.push(format!("{indent}{prefix}{rest}"));
        }
    }

    let replacement = out_lines.join("\n");
    let new_cursor = block_start + replacement.len();
    buffer.replace_range(block_start..block_end, &replacement);
    buffer.set_cursor(new_cursor);
    true
}

/// Insert a structured Markdown block template at the cursor position.
pub fn insert_markdown_block(buffer: &mut TextBuffer, template: MarkdownBlockTemplate) -> bool {
    let cursor = buffer.cursor();
    let line_idx = buffer.byte_to_line(cursor);
    let line_text = buffer.line_text(line_idx);
    let needs_leading_nl = !line_text.trim().is_empty() && cursor > buffer.line_to_byte(line_idx);
    let prefix = if needs_leading_nl { "\n\n" } else { "" };

    let (body, cursor_rel) = match template {
        MarkdownBlockTemplate::HorizontalRule => ("---\n", 4),
        MarkdownBlockTemplate::CodeBlock => ("```\n\n```\n", 4),
        MarkdownBlockTemplate::CalloutNote => ("> [!NOTE]\n> \n", 12),
        MarkdownBlockTemplate::Table => (
            "| Column 1 | Column 2 | Column 3 |\n| :--- | :---: | ---: |\n| Value 1 | Value 2 | Value 3 |\n",
            2,
        ),
        MarkdownBlockTemplate::MathBlock => ("$$\n\n$$\n", 3),
        MarkdownBlockTemplate::Footnote => ("[^1]\n\n[^1]: ", 12),
    };

    let full = format!("{prefix}{body}");
    let new_cursor = cursor + prefix.len() + cursor_rel;
    buffer.replace_range(cursor..cursor, &full);
    buffer.set_cursor(new_cursor);
    true
}

/// Format the GFM table containing the cursor (aligning columns and padding cells
/// cleanly while preserving per-column alignments and inline formatting).
///
/// Returns `true` if a table was found and reformatted.
pub fn format_table_at_cursor(buffer: &mut TextBuffer, doc: &MarkdownDocument) -> bool {
    let line_idx = buffer.byte_to_line(buffer.cursor());
    let Some(table) = doc.table_at_line(line_idx) else {
        return false;
    };

    let col_count = table.alignments.len();
    if col_count == 0 || table.rows.is_empty() {
        return false;
    }

    // Extract raw cell text for every row so inline syntax (`**bold**`, `` `code` ``) is preserved.
    let mut raw_rows: Vec<(bool, Vec<String>)> = Vec::with_capacity(table.rows.len());
    let mut col_widths = vec![3usize; col_count];

    for row in &table.rows {
        let line_text = buffer.line_text(row.line_idx);
        let mut cells = Vec::with_capacity(col_count);
        for (c, col_w) in col_widths.iter_mut().enumerate().take(col_count) {
            let text = row
                .cells
                .get(c)
                .and_then(|cell| line_text.get(cell.raw_range.clone()))
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let char_w = text.chars().count();
            if char_w > *col_w {
                *col_w = char_w;
            }
            cells.push(text);
        }
        raw_rows.push((row.is_header, cells));
    }

    let mut formatted_lines = Vec::with_capacity(table.rows.len() + 1);
    let mut emitted_delimiter = false;

    for (is_header, cells) in raw_rows {
        let mut line = String::from("|");
        for (c, cell) in cells.iter().enumerate() {
            let w = col_widths[c];
            let pad = w.saturating_sub(cell.chars().count());
            let align = table
                .alignments
                .get(c)
                .copied()
                .unwrap_or(TableAlignment::Left);
            line.push(' ');
            match align {
                TableAlignment::Left => {
                    line.push_str(cell);
                    for _ in 0..pad {
                        line.push(' ');
                    }
                }
                TableAlignment::Right => {
                    for _ in 0..pad {
                        line.push(' ');
                    }
                    line.push_str(cell);
                }
                TableAlignment::Center => {
                    let left_pad = pad / 2;
                    let right_pad = pad - left_pad;
                    for _ in 0..left_pad {
                        line.push(' ');
                    }
                    line.push_str(cell);
                    for _ in 0..right_pad {
                        line.push(' ');
                    }
                }
            }
            line.push_str(" |");
        }
        formatted_lines.push(line);

        if is_header && !emitted_delimiter {
            let mut delim = String::from("|");
            for (c, &w) in col_widths.iter().enumerate() {
                let align = table
                    .alignments
                    .get(c)
                    .copied()
                    .unwrap_or(TableAlignment::Left);
                delim.push(' ');
                match align {
                    TableAlignment::Left => {
                        delim.push(':');
                        for _ in 0..w.saturating_sub(1).max(2) {
                            delim.push('-');
                        }
                    }
                    TableAlignment::Center => {
                        delim.push(':');
                        for _ in 0..w.saturating_sub(2).max(1) {
                            delim.push('-');
                        }
                        delim.push(':');
                    }
                    TableAlignment::Right => {
                        for _ in 0..w.saturating_sub(1).max(2) {
                            delim.push('-');
                        }
                        delim.push(':');
                    }
                }
                delim.push_str(" |");
            }
            formatted_lines.push(delim);
            emitted_delimiter = true;
        }
    }

    let block_start = buffer.line_to_byte(table.line_range.start);
    let block_end = buffer
        .line_content_byte_range(table.line_range.end.saturating_sub(1))
        .end;
    let replacement = formatted_lines.join("\n");
    let existing = buffer.slice_bytes(block_start..block_end);
    if existing == replacement {
        return false;
    }

    let new_cursor = buffer.cursor().min(block_start + replacement.len());
    buffer.replace_range(block_start..block_end, &replacement);
    buffer.set_cursor(new_cursor);
    true
}

fn word_range_at_cursor(buffer: &TextBuffer) -> Option<Range<usize>> {
    let cursor = buffer.cursor();
    let line_idx = buffer.byte_to_line(cursor);
    let line_range = buffer.line_content_byte_range(line_idx);
    let line_text = buffer.slice_bytes(line_range.clone());
    if line_text.is_empty() {
        return None;
    }
    let rel = cursor.saturating_sub(line_range.start).min(line_text.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';

    // Find start of word touching `rel` (either char at `rel` or char before `rel`).
    let anchor = if rel < line_text.len() && line_text[rel..].chars().next().is_some_and(is_word) {
        rel
    } else if rel > 0 && line_text[..rel].chars().next_back().is_some_and(is_word) {
        rel - line_text[..rel].chars().next_back().unwrap().len_utf8()
    } else {
        return None;
    };

    let mut start = anchor;
    while start > 0 {
        let prev = line_text[..start].chars().next_back().unwrap();
        if is_word(prev) {
            start -= prev.len_utf8();
        } else {
            break;
        }
    }
    let mut end = anchor;
    while end < line_text.len() {
        let ch = line_text[end..].chars().next().unwrap();
        if is_word(ch) {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    (start < end).then_some((line_range.start + start)..(line_range.start + end))
}

fn selected_line_bounds(buffer: &TextBuffer) -> (usize, usize) {
    let sel = buffer.selection().range();
    let start_line = buffer.byte_to_line(sel.start);
    let mut end_line = buffer.byte_to_line(sel.end);
    if sel.end > sel.start && end_line > start_line && sel.end == buffer.line_to_byte(end_line) {
        end_line -= 1;
    }
    (start_line, end_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_format_wraps_unwraps_and_inserts_paired() {
        let mut buf = TextBuffer::from_str("hello world");
        buf.set_cursor(1); // inside "hello"
        assert!(toggle_inline_format(&mut buf, "**"));
        assert_eq!(buf.text(), "**hello** world");

        // Toggling again unwraps cleanly.
        assert!(toggle_inline_format(&mut buf, "**"));
        assert_eq!(buf.text(), "hello world");

        // Explicit selection wrap & unwrap.
        buf.set_selection(Selection::new(6, 11));
        assert!(toggle_inline_format(&mut buf, "=="));
        assert_eq!(buf.text(), "hello ==world==");
        assert!(toggle_inline_format(&mut buf, "=="));
        assert_eq!(buf.text(), "hello world");

        // Empty buffer inserts paired delimiters with cursor in the middle.
        let mut empty = TextBuffer::from_str("");
        assert!(toggle_inline_format(&mut empty, "*"));
        assert_eq!(empty.text(), "**");
        assert_eq!(empty.cursor(), 1);
    }

    #[test]
    fn heading_and_prefix_toggles_work() {
        let mut buf = TextBuffer::from_str("Title\nBody");
        buf.set_cursor(0);
        assert!(set_heading_level(&mut buf, 2));
        assert_eq!(buf.text(), "## Title\nBody");
        // Setting same level removes heading.
        assert!(set_heading_level(&mut buf, 2));
        assert_eq!(buf.text(), "Title\nBody");

        // Toggle quote on line 2.
        buf.set_cursor(6);
        assert!(toggle_line_prefix(&mut buf, "> "));
        assert_eq!(buf.text(), "Title\n> Body");
        assert!(toggle_line_prefix(&mut buf, "> "));
        assert_eq!(buf.text(), "Title\nBody");
    }

    #[test]
    fn table_formatter_aligns_columns_and_preserves_formatting() {
        let md = "| Name | Score | Notes |\n| :--- | :---: | ---: |\n| **Ada** | 100 | `ok` |\n| Bob | 7 | hi |\n";
        let mut buf = TextBuffer::from_str(md);
        buf.set_cursor(5);
        let doc = MarkdownDocument::parse(&buf.text(), buf.revision());
        assert!(format_table_at_cursor(&mut buf, &doc));
        let expected = "\
| Name    | Score | Notes |
| :------ | :---: | ----: |
| **Ada** |  100  |  `ok` |
| Bob     |   7   |    hi |
";
        assert_eq!(buf.text(), expected);
    }

    #[test]
    fn latex_math_pretty_printer_maps_symbols_and_scripts() {
        let mut out = String::new();
        let mut segs = Vec::new();
        push_pretty_latex_math(
            r"\alpha + \beta \leq \infty, x^2 + H_2O",
            0,
            &mut out,
            &mut segs,
        );
        assert_eq!(out, "α + β ≤ ∞, x² + H₂O");
        assert!(!segs.is_empty());
    }

    #[test]
    fn code_tokenizer_highlights_rust_keywords_strings_comments_and_numbers() {
        let line = r#"let x = 42; // "not a string" "#;
        let mut spans = Vec::new();
        tokenize_code_line(line, 100, Some("rust"), &mut spans);
        assert!(
            spans.iter().any(|(r, f)| *f == StyleFlags::CODE_KEYWORD
                && &line[r.start - 100..r.end - 100] == "let")
        );
        assert!(spans.iter().any(
            |(r, f)| *f == StyleFlags::CODE_NUMBER && &line[r.start - 100..r.end - 100] == "42"
        ));
        assert!(spans.iter().any(|(r, f)| *f == StyleFlags::CODE_COMMENT
            && line[r.start - 100..r.end - 100].starts_with("//")));
    }
}
