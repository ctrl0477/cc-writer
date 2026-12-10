# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.1] - 2026-12-11

### Fixed
- Library left pane stays open and keeps rendering while you drag notes, image assets, or folders. It previously hid mid-drag because the drag briefly reported the pointer as having left the pane.

## [0.2.0] - 2026-12-11

### Added
- Drag and drop in the Library to move notes, image assets, and folders. Drop onto a folder to move into it, onto a note or image to move into its folder, or onto empty space to move to the vault root. Comments, archives, and proof ignores follow the moved note or folder. Folders can't be dropped into themselves or their descendants, and no-op drops are ignored. If the open note moves, the editor follows it.
- Settings → Vaults → Library → Sort Order controls how the Library orders folders, subfolders, and notes: Recently Opened (default, unchanged), Alphabetical (A–Z), or Alphabetical (Z–A). Folders still list before notes, and the choice applies to every open window immediately.
- Rendered Markdown shows image previews for standalone `![alt](path)` lines. Paths resolve relative to the note's folder, then the vault root (percent-encoded names such as `%20` work). Missing files show a `MISSING` card, remote URLs show a `WEB` card and are never fetched, and files that cannot be decoded (e.g. SVG) show a text-only card. Cmd+Click opens a local image in the default app.
- `.docx` export embeds Markdown images (`![alt](path)`) in place. Paths resolve against the note's folder, then the vault root, with the same rules as Rendered mode. Repeated images are stored once. GIF and BMP are embedded alongside PNG and JPEG. Missing, remote, or unsupported images become a visible `[Missing image: …]`, `[Image not embedded …]`, or `[Unsupported image: …]` note at that spot, and the export still succeeds.

### Changed
- Quick Switcher (`Cmd+P`) vim navigation moved from `Ctrl+J` / `Ctrl+K` to `Cmd+J` / `Cmd+K`. `Ctrl+N` / `Ctrl+P` still move down and up.

## [0.1.4] - 2026-12-11

### Fixed
- Library right-click context menu closes when the left pane hides, so it no longer lingers after the pane is dismissed.

## [0.1.3] - 2026-12-11

### Fixed
- Library pane no longer stays open while its right-click context menu is shown; autohide resumes normally.
- Editor shortcuts (e.g. `Cmd+K` insert link) no longer act on the document underneath while Quick Switcher or Settings is open. `Cmd+P` and `Cmd+,` still toggle those overlays.
- Ignored Proof suggestions stay suppressed when typing near them, instead of being dropped from the saved ignores on the next proof pass.

## [0.1.2] - 2026-12-10

### Fixed
- Settings rows no longer overflow the settings box: long descriptions wrap inside the row, and controls (toggles, steppers, font pickers) stay visible and clickable instead of being pushed out of the modal.

## [0.1.1] - 2026-12-09

### Fixed
- Scroll wheel inside Settings lists (font picker, proofing dictionary, Harper rules) no longer scrolls the whole settings modal behind them.

## [0.1.0] - 2026-12-09

### Added
- Distraction-free, Vim-first Markdown editor built natively for Apple Silicon macOS (GPUI).
- Dual editing modes: Styled Raw Markdown and Rendered Markdown (Live Preview) with active-line raw reveal (`Cmd+E` / `:render`), plus Focus Dimming (`Off`, `Sentence`, `Paragraph`).
- Full Vim modal editing (`i`/`a`/`o`, `v`/`V`/`Ctrl+V`, `R`, `:`, `/`/`?`, `.`, registers, text objects, ex commands) alongside standard macOS shortcuts.
- Multi-vault Library pane (`:library`, `:vault`) with plain `.md` storage, folder/note management, and Quick Switcher (`Cmd+P` / `:find`).
- Local, offline grammar and spelling proofing powered by Harper (`:proof`), inline hover popover, Option+hover quick fixes, and per-vault dictionary/ignore lists.
- Sidecar Comments (`:comment`, `:comments`) and Archives (`:snapshot`, `:archive`) stored cleanly in `.ccwriter/`.
- Live document Stats (`:stats`) excluding YAML frontmatter, plus built-in `:onboarding` interactive guide.
- Unified Settings (`Cmd+,` / `:settings`) with built-in `One Dark`, `One Light`, and `Bamboo` themes and custom TOML theme support.
- Native macOS `.app` bundler (`ccw-bundle`) with Markdown file type associations and ad-hoc signing.

[Unreleased]: https://github.com/ctrl0477/cc-writer/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/ctrl0477/cc-writer/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ctrl0477/cc-writer/compare/v0.1.4...v0.2.0
[0.1.4]: https://github.com/ctrl0477/cc-writer/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/ctrl0477/cc-writer/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/ctrl0477/cc-writer/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/ctrl0477/cc-writer/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ctrl0477/cc-writer/releases/tag/v0.1.0
