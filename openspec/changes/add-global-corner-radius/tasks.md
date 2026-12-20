# Tasks

## 1. Config value and clamping (ccw-core)

- [x] 1.1 Add `pub corner_radius: f32` (default `0.0`) to `AppearanceConfig` in `crates/ccw-core/src/config.rs`, plus `pub const CORNER_RADIUS_MAX_PX: f32 = 16.0`. Verify `cargo build -p ccw-core` succeeds.
- [x] 1.2 Add `AppearanceConfig::effective_corner_radius(&self) -> f32` (non-finite or negative → 0, otherwise clamp to `0..=16`). Verify with new unit tests covering 0, 4.5, 16, 40 → 16, -3 → 0 and NaN/inf → 0.
- [x] 1.3 Add config tests: `AppConfig::default()` has radius 0; a legacy TOML (`[appearance]\nfont_size_px = 18.0\n`) loads with radius 0 and keeps font size 18; a radius of 6 round-trips through `toml::to_string_pretty` / `from_str` and writes `corner_radius = 6.0` under `[appearance]`. Verify `cargo test -p ccw-core config` passes.

## 2. Shared radius helper (cc-writer/ui)

- [x] 2.1 In `crates/cc-writer/src/ui/mod.rs`, add the `AtomicU32`-backed cache with `set_ui_corner_radius(f32)` / `ui_corner_radius() -> Pixels`, the `UiCorners` extension trait (`ui_rounded()`, blanket for `Styled`), and `ui_div()`. Keep `sharp_div()` as a temporary alias until task 3.2. Verify `cargo build -p cc-writer` succeeds.
- [x] 2.2 In `crates/cc-writer/src/main.rs`, after `cx.set_global(AppConfigGlobal(config))`, seed the cache from `effective_corner_radius()` and register `cx.observe_global::<AppConfigGlobal>` to re-sync it (detach the subscription). Verify by setting `corner_radius = 8` in `config.toml`, launching with `cargo run -p cc-writer`, and seeing rounded corners once group 3 lands.
- [x] 2.3 Rewrite the `ui/mod.rs` module docs: replace "All UI surfaces MUST maintain sharp 0px corners" with the rule that corners come only from `ui_rounded()` / `ui_div()`, and note that canvas-painted marks stay square. Verify by reviewing the doc text in the diff.

## 3. Migrate every GUI surface

- [x] 3.1 Replace every `.rounded_none()` with `.ui_rounded()` across `crates/cc-writer/src` (editor, overlays, panes, settings). Verify `grep -rn "rounded_none" crates/cc-writer/src` returns nothing.
- [x] 3.2 Replace every `sharp_div()` with `ui_div()`, delete `sharp_div`, and update imports. Verify `grep -rn "sharp_div" crates/` returns nothing and `cargo build` succeeds.
- [x] 3.3 Update the `//! Sharp-cornered (0px radius) …` file headers in the overlays and other modules so they no longer claim 0 px. Verify `grep -rn "0px radius" crates/cc-writer/src` returns nothing.
- [x] 3.4 Confirm `crates/cc-writer/src/editor/canvas.rs` paint code (cursor, selection, highlights, code blocks, table borders) does not use the radius. Verify `grep -n "ui_rounded\|ui_corner_radius" crates/cc-writer/src/editor/canvas.rs` returns nothing.
- [x] 3.5 Visual check with `cargo run -p cc-writer` at `corner_radius` 0, 6 and 16 in `config.toml`. At 0 the UI must look unchanged from `main`. At 6 and 16, check panes, Settings tabs, the Quick Switcher, the Ex bar, the proof hover and the quick-fix modal for consistent rounding. Fix any visible child overhang with parent padding on the 4 px grid, never with per-element radii. Also check that a multi-line selection stays square.

## 4. Settings › Appearance stepper

- [x] 4.1 Add a "Corner radius" `−` / value / `+` row to `crates/cc-writer/src/settings/appearance_tab.rs`, next to the font size / line height / heading scale controls, using `step_btn` with ids `app-cr-dec` / `app-cr-inc`. Snap to whole pixels, step by 1, clamp to `0..=CORNER_RADIUS_MAX_PX`, call `persist_config_and_sync(false, false, false, cx)` and `set_info("Corner radius: N px")`. Verify in the running app that 0 cannot go lower, 16 cannot go higher, and every open window updates live.
- [x] 4.2 Verify persistence: set the radius to 6 in Settings, quit, confirm `config.toml` has `corner_radius = 6.0` under `[appearance]`, then relaunch and confirm 6 px corners.

## 5. Docs and changelog

- [x] 5.1 Add an entry under `## [Unreleased]` › `### Added` in `CHANGELOG.md`, from the user's point of view: a global corner radius set in Settings › Appearance or `corner_radius` in `config.toml`, defaulting to 0 (square). Verify the entry is present.
- [x] 5.2 Update the Settings row in the `README.md` feature table to mention the corner radius. Verify by reviewing the README diff.

## 6. Integration checks

- [x] 6.1 Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. Verify all three pass with no warnings.
