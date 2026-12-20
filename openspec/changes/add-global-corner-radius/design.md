# Design

## Context

- Corner shape is hard-coded today. `crates/cc-writer/src/ui/mod.rs` documents "All UI surfaces MUST maintain sharp 0px corners" and provides `sharp_div()` (`div().rounded_none()`). Across 14 GUI files there are about 590 `rounded_none()` / `sharp_div()` call sites.
- Many of those sites sit in helpers with no `cx` parameter: `sharp_div()` itself, `cursor_badge(mode, color, theme)`, and builders that take only `&Theme`. Passing a `cx` or radius argument to every one would touch many signatures for no behavioural gain.
- Config lives in `ccw-core::config::AppearanceConfig` (`#[serde(default)]`). The GUI reaches it through the `AppConfigGlobal` GPUI global. Settings changes go through `persist_config_and_sync`, which saves `config.toml` and emits `SyncAllWindows`.
- Project rules: logic belongs in `ccw-core` where possible, there are no new `unwrap()` calls outside tests, and the code must pass fmt, clippy and tests.

## Goals / Non-Goals

**Goals:**
- Give every GUI surface one radius source, so changing a single number changes every corner.
- Keep the migration mechanical: a call-site rename, with no signature changes.
- Keep a radius of 0 producing exactly today's rendering.

**Non-Goals:**
- Clipping children to rounded parents. GPUI content masks are rectangular (see Risks).
- An ex command. The existing font size, line height and heading scale controls have none, and this follows that precedent.

## Decisions

### 1. Store the value in `AppearanceConfig`; clamp in `ccw-core`
Add `pub corner_radius: f32` (default `0.0`) to `AppearanceConfig`. Add `pub const CORNER_RADIUS_MAX_PX: f32 = 16.0` and `AppearanceConfig::effective_corner_radius(&self) -> f32`, which returns 0 for non-finite or negative values and otherwise clamps to `0..=16`.
- The raw value stays as written on disk, so the user's file is never rewritten behind their back until they use the Settings stepper. Clamping happens when the value is read.
- The logic is pure, so it is unit-tested headlessly in `ccw-core`.
- *Alternative considered:* a custom deserializer that clamps on load. Rejected because it silently rewrites the user's value on the next save of any other setting.

### 2. A cached process-wide radius, synced from the config global
In `ui/mod.rs`, keep `static CORNER_RADIUS_BITS: AtomicU32` (the bits of an `f32`). `pub fn ui_corner_radius() -> Pixels` reads it. At startup, after `cx.set_global(AppConfigGlobal(..))`, store the initial value and register `cx.observe_global::<AppConfigGlobal>(..)` to re-store `effective_corner_radius()` on every change.
- The observer catches every mutation path (Settings, ex commands, future code) without each caller having to remember to sync.
- Helpers without `cx` can read the radius, so no signatures change.
- *Alternative considered:* pass the radius (or `&App`) through every builder. That is more idiomatic GPUI, but it means hundreds of signature edits across 14 files for the same result.
- *Alternative considered:* a separate `Global` holding only the radius. Rejected because it still needs `cx` at each call site.

### 3. One helper replaces `rounded_none()` everywhere
- Add an extension trait `UiCorners: Styled` with `fn ui_rounded(self) -> Self { self.rounded(ui_corner_radius()) }`, blanket-implemented for every `Styled` type.
- Rename `sharp_div()` to `ui_div()` (`div().ui_rounded()`).
- Replace every `.rounded_none()` with `.ui_rounded()` across `crates/cc-writer/src`.
- After the migration, `rounded_none()` should not appear in GUI code. A `grep` check in the tasks enforces this.
- Rename the module docs' rule to "corners MUST come from `ui_rounded()` / `ui_div()`; never hard-code a radius". Update the per-file `//! Sharp-cornered (0px radius)` headers to match.

### 4. Canvas painting is untouched
`editor/canvas.rs` paints cursor, selection, highlights and code block backgrounds with `paint_quad(fill(..))`. It does not call `rounded_none()`, so the migration naturally leaves it square, as the spec requires. No change is needed there. The task list includes a check that no canvas code starts using the helper.

### 5. Settings stepper mirrors font size
Add a "Corner radius" row to the Appearance tab, with `−` / value / `+` built from the existing `step_btn` pattern (1 px steps, clamped `0..=16`). On click it mutates `AppConfigGlobal`, calls `persist_config_and_sync(false, false, false, cx)` and shows an info message ("Corner radius: N px"). The value label shows the effective radius rounded to a whole pixel, or one decimal place if the configured value is fractional. The stepper first snaps a fractional value to a whole number, then steps.

## Risks / Trade-offs

- [Children with their own background overhang a rounded parent's corners, for example a modal header bar or a selected list row flush to a pane edge] → Every surface uses the same radius, so flush children are rounded too and the overhang is at most a sub-pixel sliver at small radii. During implementation, visually check the modals, the Settings window and the panes at 0, 6 and 16 px. Where a flush child visibly overhangs, give the parent enough inner padding (on the 4 px grid) rather than adding per-element radii.
- [The global static lives outside GPUI's state model] → It is written only by the observer and read only during render, on a single thread with relaxed ordering. It is documented in the module docs. The observer guarantees it never goes stale relative to `AppConfigGlobal`.
- [Large mechanical diff (about 590 lines)] → The rename is pure search-and-replace, and a radius of 0 renders identically (`rounded(px(0.))` equals `rounded_none()`). Doing the migration in its own commit keeps review easy.
- [Previews in the Appearance tab, such as the live preview card, also round] → This is intended: the preview should reflect the real UI.

## Migration Plan

No data migration is needed. Existing `config.toml` files have no `corner_radius` key, so they deserialize to `0.0` through `serde(default)`. The first save from Settings writes the key. To roll back, revert the change: the extra key is ignored by older builds, because `serde` skips unknown fields on structs that are not `deny_unknown_fields`.
