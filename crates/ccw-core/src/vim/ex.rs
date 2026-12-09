//! Vim Ex command-line (`:`) parser.

use crate::config::FocusDimmingMode;
use crate::vim::search::{LineRangeSpec, SubstituteFlags, SubstituteSpec};

/// Parsed Ex command ready for execution or host app dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExCommand {
    Write {
        path: Option<String>,
    },
    Quit {
        force: bool,
    },
    WriteQuit {
        force: bool,
        path: Option<String>,
    },
    Reload,
    NoHighlight,
    GotoLine(usize),
    Substitute(SubstituteSpec),
    Settings,
    Library,
    Proof,
    ResetIgnored,
    Comments,
    Archive,
    Stats,
    Find,
    Focus(Option<FocusDimmingMode>),
    Render(Option<bool>),
    Theme(Option<String>),
    Vault(Option<String>),
    NewNote(Option<String>),
    NewFolder(Option<String>),
    Rename(Option<String>),
    Delete(Option<String>),
    Onboarding,
    FormatTable,
    Export {
        path: Option<String>,
    },
    Comment {
        from_visual: bool,
    },
    Snapshot {
        label: Option<String>,
        from_visual: bool,
    },
}

/// Parse a raw Ex command string (without the leading `:`).
pub fn parse_ex_command(raw: &str) -> Result<ExCommand, String> {
    let input = raw.trim();
    if input.is_empty() {
        return Err(String::new());
    }

    // Pure numeric line jump (e.g. `:42`).
    if input.chars().all(|c| c.is_ascii_digit())
        && let Ok(line_num) = input.parse::<usize>()
    {
        return Ok(ExCommand::GotoLine(line_num.max(1)));
    }

    // Parse optional leading range prefix (`%`, `'<,'>`, `1,10`, `.`).
    let (range_opt, rest) = parse_leading_range(input);
    let from_visual = range_opt == Some(LineRangeSpec::VisualSelection);

    // Check for substitute (`s` or `substitute`) followed by a non-alphanumeric delimiter.
    if let Some(sub) = try_parse_substitute(range_opt.unwrap_or(LineRangeSpec::CurrentLine), rest)?
    {
        return Ok(ExCommand::Substitute(sub));
    }

    // Split command verb and optional argument tail.
    let rest = rest.trim();
    let (cmd, arg) = match rest.find(|c: char| c.is_whitespace()) {
        Some(idx) => (&rest[..idx], rest[idx..].trim()),
        None => (rest, ""),
    };
    let opt_arg = if arg.is_empty() {
        None
    } else {
        Some(arg.to_string())
    };

    match cmd {
        "w" | "write" => Ok(ExCommand::Write { path: opt_arg }),
        "q" | "quit" => Ok(ExCommand::Quit { force: false }),
        "q!" | "quit!" => Ok(ExCommand::Quit { force: true }),
        "wq" | "x" | "xit" => Ok(ExCommand::WriteQuit {
            force: false,
            path: opt_arg,
        }),
        "wq!" | "x!" | "xit!" => Ok(ExCommand::WriteQuit {
            force: true,
            path: opt_arg,
        }),
        "e!" | "edit!" | "reload" => Ok(ExCommand::Reload),
        "noh" | "nohl" | "nohlsearch" => Ok(ExCommand::NoHighlight),
        "settings" | "prefs" | "preferences" => Ok(ExCommand::Settings),
        "library" | "lib" => Ok(ExCommand::Library),
        "proof" => Ok(ExCommand::Proof),
        "reset-ignored" | "reset_ignored" => Ok(ExCommand::ResetIgnored),
        "comments" => Ok(ExCommand::Comments),
        "archive" => Ok(ExCommand::Archive),
        "stats" => Ok(ExCommand::Stats),
        "find" => Ok(ExCommand::Find),
        "focus" => {
            let mode = match arg.to_ascii_lowercase().as_str() {
                "" => None,
                "off" | "none" => Some(FocusDimmingMode::Off),
                "sentence" | "sent" | "s" => Some(FocusDimmingMode::Sentence),
                "paragraph" | "para" | "p" => Some(FocusDimmingMode::Paragraph),
                other => {
                    return Err(format!(
                        "Invalid focus mode '{other}' (expected off, sentence, or paragraph)"
                    ));
                }
            };
            Ok(ExCommand::Focus(mode))
        }
        "render" => {
            let target = match arg.to_ascii_lowercase().as_str() {
                "" | "toggle" => None,
                "on" | "true" | "1" | "enable" => Some(true),
                "off" | "false" | "0" | "disable" => Some(false),
                other => {
                    return Err(format!(
                        "Invalid render argument '{other}' (expected on, off, or toggle)"
                    ));
                }
            };
            Ok(ExCommand::Render(target))
        }
        "theme" => Ok(ExCommand::Theme(opt_arg)),
        "vault" => Ok(ExCommand::Vault(opt_arg)),
        "new-note" | "new_note" | "newnote" => Ok(ExCommand::NewNote(opt_arg)),
        "new-folder" | "new_folder" | "newfolder" | "mkdir" => Ok(ExCommand::NewFolder(opt_arg)),
        "rename" => Ok(ExCommand::Rename(opt_arg)),
        "delete" | "trash" => Ok(ExCommand::Delete(opt_arg)),
        "onboarding" => Ok(ExCommand::Onboarding),
        "fmt" | "format" | "format-table" => Ok(ExCommand::FormatTable),
        "export" | "export-docx" | "export_docx" => Ok(ExCommand::Export { path: opt_arg }),
        "comment" => Ok(ExCommand::Comment { from_visual }),
        "snapshot" => Ok(ExCommand::Snapshot {
            label: opt_arg,
            from_visual,
        }),
        _ => Err(format!("E492: Not an editor command: {raw}")),
    }
}

fn parse_leading_range(input: &str) -> (Option<LineRangeSpec>, &str) {
    if let Some(rest) = input.strip_prefix('%') {
        return (Some(LineRangeSpec::WholeFile), rest.trim_start());
    }
    if let Some(rest) = input.strip_prefix("'<,'>") {
        return (Some(LineRangeSpec::VisualSelection), rest.trim_start());
    }
    if let Some(rest) = input.strip_prefix('.') {
        return (Some(LineRangeSpec::CurrentLine), rest.trim_start());
    }

    // Check for `start,end` numeric line range (e.g. `1,10s/a/b/g`).
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 {
        let start_1based = input[..i].parse::<usize>().unwrap_or(1);
        if i < bytes.len() && bytes[i] == b',' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                let end_1based = input[i + 1..j].parse::<usize>().unwrap_or(start_1based);
                return (
                    Some(LineRangeSpec::Explicit {
                        start_1based,
                        end_1based,
                    }),
                    input[j..].trim_start(),
                );
            } else if j < bytes.len() && bytes[j] == b'$' {
                return (
                    Some(LineRangeSpec::Explicit {
                        start_1based,
                        end_1based: usize::MAX,
                    }),
                    input[j + 1..].trim_start(),
                );
            }
        } else {
            return (
                Some(LineRangeSpec::Explicit {
                    start_1based,
                    end_1based: start_1based,
                }),
                input[i..].trim_start(),
            );
        }
    }

    (None, input)
}

fn try_parse_substitute(
    range: LineRangeSpec,
    rest: &str,
) -> Result<Option<SubstituteSpec>, String> {
    let after_cmd = if let Some(s) = rest.strip_prefix("substitute") {
        s
    } else if let Some(s) = rest.strip_prefix('s') {
        s
    } else {
        return Ok(None);
    };

    let Some(delim) = after_cmd.chars().next() else {
        return Ok(None);
    };
    // Must be a punctuation/symbol delimiter (so `:stats`, `:settings`, `:snapshot` aren't treated as `:s`).
    if delim.is_alphanumeric() || delim.is_whitespace() {
        return Ok(None);
    }

    let body = &after_cmd[delim.len_utf8()..];
    let (pattern, rest_after_pat) = split_unescaped(body, delim);
    let (replacement, flags_str) = match rest_after_pat {
        Some(after) => {
            let (rep, after_rep) = split_unescaped(after, delim);
            (rep, after_rep.unwrap_or(""))
        }
        None => {
            return Err("E486: Missing replacement delimiter in :s command".to_string());
        }
    };

    let mut flags = SubstituteFlags::default();
    for ch in flags_str.trim().chars() {
        match ch {
            'g' => flags.global = true,
            'i' | 'I' => flags.case_insensitive = ch == 'i',
            'c' => flags.confirm = true,
            other => {
                return Err(format!("E488: Invalid :s flag '{other}'"));
            }
        }
    }

    Ok(Some(SubstituteSpec {
        range,
        pattern,
        replacement,
        flags,
    }))
}

fn split_unescaped(input: &str, delim: char) -> (String, Option<&str>) {
    let mut out = String::new();
    let mut chars = input.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            if let Some((_, next_ch)) = chars.peek().copied() {
                if next_ch == delim {
                    chars.next();
                    out.push(delim);
                    continue;
                }
                // Preserve other escapes (like `\n`, `\t`, `\1`, `\b`, `\d`) for regex/replacement.
                chars.next();
                out.push('\\');
                out.push(next_ch);
                continue;
            }
            out.push('\\');
        } else if ch == delim {
            return (out, Some(&input[idx + delim.len_utf8()..]));
        } else {
            out.push(ch);
        }
    }
    (out, None)
}

/// Dynamic host context used to populate Ex command argument completions
/// (such as available color themes and registered vaults).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExCompletionContext {
    pub themes: Vec<String>,
    pub vaults: Vec<String>,
}

/// A single Ex command-line suggestion item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExSuggestion {
    /// Full command-line text (without leading `:`) inserted when this suggestion is accepted.
    pub completion: String,
    /// Primary label displayed in the suggestion list.
    pub label: String,
    /// Optional usage / alias hint shown beside the label.
    pub detail: String,
    /// Short human-readable description.
    pub description: String,
}

struct ExCommandSpec {
    name: &'static str,
    aliases: &'static [&'static str],
    detail: &'static str,
    description: &'static str,
    completion_override: Option<&'static str>,
    range_preferred: bool,
}

const EX_COMMAND_SPECS: &[ExCommandSpec] = &[
    ExCommandSpec {
        name: "w",
        aliases: &["write"],
        detail: "[path]",
        description: "Save document",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "q",
        aliases: &["quit"],
        detail: "",
        description: "Close window",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "q!",
        aliases: &["quit!"],
        detail: "",
        description: "Force close without saving",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "wq",
        aliases: &["x", "xit"],
        detail: "[path]",
        description: "Save and close window",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "wq!",
        aliases: &["x!", "xit!"],
        detail: "[path]",
        description: "Force save and close window",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "find",
        aliases: &[],
        detail: "",
        description: "Open Quick Switcher",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "library",
        aliases: &["lib"],
        detail: "",
        description: "Toggle Library pane",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "proof",
        aliases: &[],
        detail: "",
        description: "Toggle Proof tab",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "reset-ignored",
        aliases: &["reset_ignored"],
        detail: "",
        description: "Clear ignored Proof suggestions for this document",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "comments",
        aliases: &[],
        detail: "",
        description: "Toggle Comments tab",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "comment",
        aliases: &[],
        detail: "",
        description: "Add comment on cursor or selection",
        completion_override: None,
        range_preferred: true,
    },
    ExCommandSpec {
        name: "archive",
        aliases: &[],
        detail: "",
        description: "Toggle Archive tab",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "snapshot",
        aliases: &[],
        detail: "[label]",
        description: "Save file snapshot or selection snippet",
        completion_override: None,
        range_preferred: true,
    },
    ExCommandSpec {
        name: "stats",
        aliases: &[],
        detail: "",
        description: "Toggle Stats tab",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "focus",
        aliases: &[],
        detail: "[off|sentence|paragraph]",
        description: "Cycle or set focus dimming",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "render",
        aliases: &[],
        detail: "[on|off|toggle]",
        description: "Toggle Rendered Markdown preview",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "theme",
        aliases: &[],
        detail: "[name]",
        description: "Switch or list color themes",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "vault",
        aliases: &[],
        detail: "[name]",
        description: "Switch or list vaults",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "new-note",
        aliases: &["new_note", "newnote"],
        detail: "[name]",
        description: "Create a new note in the current folder",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "new-folder",
        aliases: &["new_folder", "newfolder", "mkdir"],
        detail: "[name]",
        description: "Create a new folder in the current folder",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "rename",
        aliases: &[],
        detail: "[new-name]",
        description: "Rename the active note in place",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "trash",
        aliases: &["delete"],
        detail: "[path]",
        description: "Move active note or target to Trash",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "onboarding",
        aliases: &[],
        detail: "",
        description: "Create Onboarding.md in the active vault",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "fmt",
        aliases: &["format", "format-table"],
        detail: "",
        description: "Format Markdown table at cursor",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "export",
        aliases: &["export-docx", "export_docx"],
        detail: "[path]",
        description: "Export current document to .docx",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "settings",
        aliases: &["prefs", "preferences"],
        detail: "",
        description: "Open Settings",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "noh",
        aliases: &["nohl", "nohlsearch"],
        detail: "",
        description: "Clear search highlights",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "reload",
        aliases: &["e!", "edit!"],
        detail: "",
        description: "Reload active file from disk",
        completion_override: None,
        range_preferred: false,
    },
    ExCommandSpec {
        name: "s",
        aliases: &["substitute"],
        detail: "/pat/rep/[g][i][c]",
        description: "Search and replace",
        completion_override: Some("s/"),
        range_preferred: true,
    },
];

/// Compute ranked autocomplete suggestions for a raw Ex command-line buffer
/// (without the leading `:`).
pub fn suggest_ex_commands(raw_input: &str, ctx: &ExCompletionContext) -> Vec<ExSuggestion> {
    let trimmed_start = raw_input.trim_start();

    // Pure numeric line jump (e.g. `:42`) needs no command completions.
    if !trimmed_start.is_empty() && trimmed_start.chars().all(|c| c.is_ascii_digit()) {
        return Vec::new();
    }

    let (range_prefix, rest) = split_range_prefix(trimmed_start);

    // If the user is already typing a `:s/pat/rep` substitution body, don't show verb completions.
    if is_active_substitute_body(rest) {
        return Vec::new();
    }

    // Argument completion when whitespace follows the command verb.
    if let Some(ws_idx) = rest.find(|c: char| c.is_whitespace()) {
        let verb = &rest[..ws_idx];
        let arg_query = rest[ws_idx..].trim_start();
        return suggest_ex_arguments(range_prefix, verb, arg_query, ctx);
    }

    // Command verb completion.
    let query = rest.trim();
    if query.is_empty() {
        let mut specs: Vec<&ExCommandSpec> = EX_COMMAND_SPECS.iter().collect();
        if !range_prefix.is_empty() {
            specs.sort_by_key(|s| !s.range_preferred);
        }
        return specs
            .into_iter()
            .map(|spec| spec_to_suggestion(range_prefix, spec))
            .collect();
    }

    let query_lower = query.to_ascii_lowercase();
    let mut scored: Vec<(u8, bool, usize, &ExCommandSpec)> = Vec::new();

    for spec in EX_COMMAND_SPECS {
        let name_lower = spec.name.to_ascii_lowercase();
        let rank = if name_lower == query_lower {
            Some(0)
        } else if spec
            .aliases
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&query_lower))
        {
            Some(1)
        } else if name_lower.starts_with(&query_lower) {
            Some(2)
        } else if spec
            .aliases
            .iter()
            .any(|a| a.to_ascii_lowercase().starts_with(&query_lower))
        {
            Some(3)
        } else if name_lower.contains(&query_lower)
            || spec
                .aliases
                .iter()
                .any(|a| a.to_ascii_lowercase().contains(&query_lower))
        {
            Some(4)
        } else if is_subsequence(&query_lower, &name_lower) {
            Some(5)
        } else if query_lower.len() >= 2
            && spec.description.to_ascii_lowercase().contains(&query_lower)
        {
            Some(6)
        } else {
            None
        };

        if let Some(r) = rank {
            let range_bonus = !range_prefix.is_empty() && spec.range_preferred;
            scored.push((r, !range_bonus, spec.name.len(), spec));
        }
    }

    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.name.cmp(b.3.name))
    });

    scored
        .into_iter()
        .map(|(_, _, _, spec)| spec_to_suggestion(range_prefix, spec))
        .collect()
}

fn spec_to_suggestion(range_prefix: &str, spec: &ExCommandSpec) -> ExSuggestion {
    let body = spec.completion_override.unwrap_or(spec.name);
    let completion = format!("{range_prefix}{body}");
    ExSuggestion {
        completion,
        label: spec.name.to_string(),
        detail: spec.detail.to_string(),
        description: spec.description.to_string(),
    }
}

fn suggest_ex_arguments(
    range_prefix: &str,
    verb: &str,
    arg_query: &str,
    ctx: &ExCompletionContext,
) -> Vec<ExSuggestion> {
    let candidates: Vec<(String, String)> = match verb {
        "focus" => vec![
            ("off".to_string(), "Disable focus dimming".to_string()),
            (
                "sentence".to_string(),
                "Highlight active sentence".to_string(),
            ),
            (
                "paragraph".to_string(),
                "Highlight active paragraph".to_string(),
            ),
        ],
        "render" => vec![
            ("toggle".to_string(), "Toggle Rendered Markdown".to_string()),
            ("on".to_string(), "Enable Rendered Markdown".to_string()),
            ("off".to_string(), "Disable Rendered Markdown".to_string()),
        ],
        "theme" => ctx
            .themes
            .iter()
            .map(|t| (t.clone(), "Color theme".to_string()))
            .collect(),
        "vault" => ctx
            .vaults
            .iter()
            .map(|v| (v.clone(), "Registered vault".to_string()))
            .collect(),
        _ => return Vec::new(),
    };

    let query_lower = arg_query.to_ascii_lowercase();
    let mut scored: Vec<(u8, usize, String, String)> = Vec::new();
    for (idx, (value, desc)) in candidates.into_iter().enumerate() {
        let val_lower = value.to_ascii_lowercase();
        let rank = if query_lower.is_empty() || val_lower == query_lower {
            Some(0)
        } else if val_lower.starts_with(&query_lower) {
            Some(1)
        } else if val_lower.contains(&query_lower) {
            Some(2)
        } else if is_subsequence(&query_lower, &val_lower) {
            Some(3)
        } else {
            None
        };
        if let Some(r) = rank {
            scored.push((r, idx, value, desc));
        }
    }

    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored
        .into_iter()
        .map(|(_, _, value, desc)| ExSuggestion {
            completion: format!("{range_prefix}{verb} {value}"),
            label: value,
            detail: String::new(),
            description: desc,
        })
        .collect()
}

fn split_range_prefix(input: &str) -> (&str, &str) {
    if let Some(rest) = input.strip_prefix("'<,'>") {
        return ("'<,'>", rest.trim_start());
    }
    if let Some(rest) = input.strip_prefix('%') {
        return ("%", rest.trim_start());
    }
    if let Some(rest) = input.strip_prefix('.') {
        return (".", rest.trim_start());
    }

    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 {
        if i < bytes.len() && bytes[i] == b',' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                return (&input[..j], input[j..].trim_start());
            } else if j < bytes.len() && bytes[j] == b'$' {
                return (&input[..j + 1], input[j + 1..].trim_start());
            }
        } else if i < bytes.len() {
            return (&input[..i], input[i..].trim_start());
        }
    }

    ("", input)
}

fn is_active_substitute_body(rest: &str) -> bool {
    let after_cmd = if let Some(s) = rest.strip_prefix("substitute") {
        s
    } else if let Some(s) = rest.strip_prefix('s') {
        s
    } else {
        return false;
    };
    let Some(delim) = after_cmd.chars().next() else {
        return false;
    };
    !delim.is_alphanumeric() && !delim.is_whitespace()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut hay = haystack.chars();
    for nc in needle.chars() {
        if !hay.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}
