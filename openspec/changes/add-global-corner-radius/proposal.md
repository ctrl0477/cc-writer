# Proposal

## Why

Every GUI surface in CC Writer has sharp corners. The radius is hard-coded through about 590 `rounded_none()` calls and a design-system rule in `crates/cc-writer/src/ui/mod.rs`, so users who prefer softer corners have no way to change it. One global radius setting gives them that choice. It does not add a per-element styling system, and it does not change how the app looks for anyone who never sets it.

## What Changes

- Add `corner_radius` (logical pixels, `f32`) to the `[appearance]` table of `config.toml`. The default is `0`, which keeps today's sharp corners. Existing config files without the key load unchanged.
- The app reads and clamps the value, then applies one radius to every rounded-able GUI surface: panes, settings tabs, modals, overlays, popovers, buttons, inputs, chips and the editor's chrome containers. Users set one number, not one per element type.
- Add a "Corner radius" stepper (− / value / +) to Settings › Appearance, next to font size, line height and heading scale. Changes apply live and are saved to `config.toml` the same way the other appearance settings are.
- Replace the "MUST maintain sharp 0px corners" design-system rule with "corners MUST come from the configured global radius". Swap direct `rounded_none()` calls for a single shared helper.
- Out of scope: per-element radii, a radius inside theme (colourscheme) TOML files, the native macOS window frame, and quads painted inside the text canvas (cursor, selection, proofing underlines, comment highlights, table rules). Those stay square.
- No breaking changes.

## Capabilities

### New Capabilities
- `ui-corner-radius`: The user-configurable global corner radius for GUI surfaces. Covers where it is configured, its default, how it is validated and clamped, which surfaces it applies to and which it does not, and live editing in Settings.

### Modified Capabilities
<!-- None: openspec/specs/ has no existing capabilities. -->

## Impact

- `crates/ccw-core/src/config.rs`: new `AppearanceConfig::corner_radius` field with `serde(default)`, a clamping accessor, and unit tests (default, legacy config without the key, clamping, round trip).
- `crates/cc-writer/src/ui/mod.rs`: the radius helper that replaces `sharp_div()` / `rounded_none()`, and updated module docs.
- Every GUI module that calls `rounded_none()` (editor, overlays, panes, settings: 14 files) is migrated mechanically to the helper.
- `crates/cc-writer/src/settings/appearance_tab.rs`: new stepper row.
- `CHANGELOG.md` (an `[Unreleased]` › Added entry) and `README.md` (a mention in the Settings feature row).
- No new dependencies and no changes to theme files or vault data.
