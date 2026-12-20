# CC Writer

> [!TIP]
> Run `:onboarding` inside CC Writer for an interactive quick demo of all features and Markdown syntax.

![Distraction-free canvas with Live Preview and Focus Dimming](images/Screenshot%20Demo%201.png)

![Library and Proofing side panes](images/Screenshot%20Demo%202.png)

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
| **Settings** | Unified configuration for editor, themes (`One Dark`, `One Light`, `Bamboo`, `Gruvbox`, custom TOML), a global UI corner radius (`corner_radius` under `[appearance]` in `config.toml`; default `0`, square), proofing, and vaults | Press `Cmd+,` or run `:settings` |

## Installation

```sh
brew install --cask ctrl0477/tap/cc-writer
```

## License

MIT

## Disclaimers

### Homebrew Installs
Because CC Writer is not notarized with Apple, installing it via Homebrew automatically removes the macOS Gatekeeper quarantine attribute (`com.apple.quarantine`) during installation so the app can open without a Gatekeeper warning.

### AI Usage
This project is AI-generated, and AI will continue being utilised for maintenance and development. It is not intended for production environments or critical tasks. While I test it myself, I am not responsible for any damages resulting from installing or using it, including data loss.
