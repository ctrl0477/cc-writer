//! Onboarding guide note created on demand via the `:onboarding` Vim command.

/// Display name of the onboarding note (without `.md` extension).
pub const ONBOARDING_NOTE_NAME: &str = "Onboarding";

/// Filename of the onboarding note created at the root of the active vault.
pub const ONBOARDING_NOTE_FILENAME: &str = "Onboarding.md";

/// Concise guide introducing CC Writer's features and demonstrating all supported
/// Markdown and GFM syntax in both Styled Raw and Rendered (Live Preview) modes.
pub const ONBOARDING_NOTE_CONTENT: &str = "\
---
title: Onboarding
type: Guide
---

# Onboarding

## About CC Writer

CC Writer is a distraction-free, Vim-first Markdown writing app built natively for Apple Silicon macOS. Your prose stays centered with typewriter scrolling and zero persistent chrome, while side panes remain hidden until you move to the left or right screen edge or open them with a command.

Every note is stored as a plain `.md` file — comments, archives, and vault dictionaries live cleanly inside `.ccwriter/`. Press `Cmd+E` (or run `:render`) to toggle between **Styled Raw Markdown** and **Rendered Markdown (Live Preview)**, where non-active lines render cleanly and the active line reveals raw syntax as you edit. Press `Cmd+Shift+F` (or `:focus`) to cycle Focus Dimming (`Off`, `Sentence`, `Paragraph`).

## CC Writer Features

| Feature | Description | How to Use |
| :--- | :--- | :--- |
| **Vim Design** | Modal editing (`i`/`a`/`o`, `v`/`V`/`Ctrl+V`, `R`, `:`, `/`/`?`, `.`, registers) with visual-line `j`/`k` (`gj`/`gk` logical) | Works alongside standard macOS shortcuts (`Cmd+S`, `Cmd+Z`/`Shift+Z`, `Cmd+C`/`V`/`X`, `Cmd+N`) |
| **Multi-Vault Library** | Organize folders and plain `.md` notes across multiple vaults | Hover left edge or run `:library`; switch via `:vault`; use `j`/`k`/`h`/`l`/`Enter`, `a` note, `A` folder, `r` rename, `m` move, `d` Trash |
| **Proofing** | Local, offline grammar and spelling checks powered by Harper | Hover right edge or run `:proof`; click underlines for quick fixes, add to dictionary, or `:reset-ignored` |
| **Comments** | Sidecar annotations stored in `.ccwriter/` without altering your `.md` file | Select text (or place cursor) and run `:comment`; manage in `:comments` |
| **Archives** | Whole-file `.md` snapshots and reusable selection snippets | Run `:snapshot [label]` for a file snapshot or `:'<,'>snapshot` for a snippet; browse in `:archive` |
| **Stats** | Live word, character, sentence, and paragraph counts, reading time, readability, and word frequency | Open `:stats` (YAML frontmatter is automatically excluded) |
| **Quick Switcher** | Fuzzy-jump to any note in the active vault | Press `Cmd+P` or run `:find` (`Enter` opens here; `Cmd+Enter` opens in a new window) |
| **Settings** | Unified configuration for editor, themes (`One Dark`, `One Light`, `Bamboo`, `Gruvbox`, custom TOML), proofing, and vaults | Press `Cmd+,` or run `:settings` |

## Markdown Demonstration

Press `Cmd+E` to see every supported element below switch between Styled Raw and Rendered mode. The YAML frontmatter at the top of this note collapses into a header bar in Rendered mode and is excluded from Stats and Proofing.

### Headings & Inline Formatting

#### Subheading (Level 4)

Combine **bold**, *italic*, ***bold italic***, ~~strikethrough~~, ==highlights==, H~2~O, x^2^, <kbd>Cmd+E</kbd>, and inline `code` naturally. Use [named links](https://example.com) (`Cmd+Click` to open), autolinks such as <https://example.com>, WikiLinks like [[Onboarding|this guide]], or footnotes[^1].

### Blockquotes & Callouts

> Good prose is like a windowpane. Keep the tools tucked cleanly out of sight until the moment you reach for them.

> [!TIP] Live Preview & Formatting
> Use the **Format** menu (or `Cmd+B`, `Cmd+I`, `Cmd+K`, `Cmd+1`–`6`, `:fmt`) to format prose and align Markdown tables effortlessly.

### Math & Definition Lists

Inline math renders symbols cleanly like $E = mc^2$ and $\\alpha + \\beta \\leq \\infty$, alongside display math blocks:

$$
\\sum_{i=1}^{n} x_i = \\int_0^\\infty f(t)\\,dt
$$

Markdown
: Plain-text prose with rich, distraction-free rendering.

### Images

![CC Writer Canvas Preview](assets/preview.png)

[^1]: Footnotes jump cleanly between reference and definition with `Cmd+Click`.

### Lists & Task Lists

- Unordered list item
  - Nested bullet item
1. First ordered step
2. Second ordered step
- [x] Completed task (click checkboxes in Rendered mode to toggle)
- [ ] Open task ready to check off

### Code Blocks

```rust
fn write_clearly(words: usize) -> &'static str {
    if words > 0 { \"in progress\" } else { \"begin\" }
}
```

### Tables

| Element | Alignment | Rendered Behavior |
| :--- | :---: | ---: |
| Headings | Left | Outdented `#` or clean title |
| Tables | Center | Sharp 0px grid; raw on active line |
| Checkboxes | Right | Clickable `[ ]` / `[x]` |

---
";
