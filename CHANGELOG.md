# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.3] - 2026-12-20

### Added
- Optional rounded corners: set one corner radius (0–16 px) for every panel, control and overlay in Settings › Appearance › Corner Radius, or with `corner_radius` under `[appearance]` in `config.toml`. The default stays `0`, so corners remain square unless you change it.

## [0.2.2] - 2026-12-19

### Added
- Built-in `Gruvbox` theme (dark, medium contrast), available in Settings and via `:theme Gruvbox` alongside `One Dark`, `One Light`, and `Bamboo`.

## [0.2.1] - 2026-12-19

### Fixed
- Opening a note no longer crashes when an image path has non-ASCII characters near its start (for example `![](ab写真.png)`).
- Cmd+Click on an image card only opens files with an image extension; any other referenced file is revealed in Finder instead of being launched.
- `.docx` export embeds photos with an EXIF rotation (such as portrait iPhone shots) upright and at the right size, matching the editor preview.
- Inline image previews decode in the background, so opening or scrolling to a large photo no longer freezes the editor. Cards show a Loading state until the picture is ready.
- Image preview memory stays bounded in notes with many images: off-screen previews are released once the cache is full, and pictures still on screen are never dropped from the GPU.

## [0.2.0] - 2026-12-13

### Added
- Drag and drop in the Library to move notes, image assets, and folders. Drop onto a folder to move into it, onto a note or image to move into its folder, or onto the empty space below the tree to move to the vault root. Comments, archives, and proof ignores follow the moved note or folder; invalid drops (onto self, descendants, or same location) are rejected.
- Image assets (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.svg`, `.bmp`, `.tif`, `.tiff`, `.avif`) appear in Library folders for organization without opening in the text editor, and keep their extension when renamed.
- Settings → Vaults → Library → Sort Order controls how the Library orders folders, subfolders, and notes: Recently Opened (default), Alphabetical (A–Z), or Alphabetical (Z–A). Folders always list before files, and changes apply to all open windows immediately.
- Rendered Markdown renders inline image previews for standalone `![alt](path)` lines with EXIF orientation support and bounded GPU texture caching. Paths resolve relative to the note's folder, then the vault root (including percent-encoded names and `file://` URLs). Missing, remote, and undecodable images degrade cleanly to explicit cards; Cmd+Click opens local images in the default app.
- Rendered Markdown now hides CommonMark inline code padding spaces, decodes HTML character references in prose and table cells, hides hard line break markers, and collapses link reference definitions.
- `.docx` export embeds local Markdown images (`![alt](path)`) in place with note-folder and vault-root resolution, media deduplication, GIF/BMP support alongside PNG/JPEG, and graceful placeholders for missing, remote, or unsupported images.

### Changed
- Quick Switcher (`Cmd+P`) vim navigation moved from `Ctrl+J` / `Ctrl+K` to `Cmd+J` / `Cmd+K`. `Ctrl+N` / `Ctrl+P` still move down and up.

### Fixed
- Library pane stays open while dragging entries, resumes autohide when its right-click context menu is shown, and dismisses the context menu when the pane hides or another row is clicked.
- Editor shortcuts (e.g. `Cmd+K` insert link) are suspended while modal overlays (Quick Switcher, Settings, or Proof Quick-Fix) are open. `Cmd+P` and `Cmd+,` remain active to toggle overlays.
- Ignored Proof suggestions stay suppressed across nearby edits and suggestion fixes instead of being dropped when their surrounding context changes.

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

[Unreleased]: https://github.com/ctrl0477/cc-writer/compare/v0.2.3...HEAD
[0.2.3]: https://github.com/ctrl0477/cc-writer/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/ctrl0477/cc-writer/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/ctrl0477/cc-writer/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ctrl0477/cc-writer/compare/v0.1.2...v0.2.0
[0.1.2]: https://github.com/ctrl0477/cc-writer/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/ctrl0477/cc-writer/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ctrl0477/cc-writer/releases/tag/v0.1.0
