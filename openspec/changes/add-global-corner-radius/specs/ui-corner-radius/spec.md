# Spec Delta

## Purpose

Lets users choose one corner radius that applies to every GUI surface in CC Writer, so they can soften the default sharp-cornered look without styling each element separately.

## ADDED Requirements

### Requirement: Corner radius is configured in the appearance config
The application SHALL read a single `corner_radius` value, in logical pixels, from the `[appearance]` table of `config.toml`. Theme (colourscheme) files SHALL NOT define or change the corner radius.

#### Scenario: Radius set in config.toml
- **WHEN** `config.toml` contains `[appearance]` with `corner_radius = 6`
- **THEN** the application uses a 6 px corner radius for GUI surfaces

#### Scenario: Switching theme keeps the radius
- **GIVEN** `corner_radius = 6` is configured
- **WHEN** the user switches from `One Dark` to `Gruvbox`
- **THEN** GUI surfaces keep a 6 px corner radius

### Requirement: Default corner radius is zero
When `corner_radius` is absent, the application SHALL use a radius of 0, so every GUI surface keeps sharp corners. A config file written before this feature existed SHALL load without error and without visual change.

#### Scenario: Missing key
- **WHEN** `config.toml` has an `[appearance]` table with no `corner_radius` key
- **THEN** every GUI surface renders with 0 px (square) corners

#### Scenario: No config file
- **WHEN** no `config.toml` exists
- **THEN** every GUI surface renders with 0 px (square) corners

#### Scenario: Legacy config preserves other settings
- **WHEN** a config file written before this feature, with a custom `font_size_px`, is loaded
- **THEN** the custom font size is kept and the corner radius is 0

### Requirement: Corner radius is clamped to a supported range
The effective radius SHALL be clamped to the range 0 to 16 px inclusive. A negative or non-finite value SHALL be treated as 0, and a value above 16 SHALL be treated as 16. The rest of the configuration SHALL still load.

#### Scenario: Value above maximum
- **WHEN** `corner_radius = 40` is configured
- **THEN** GUI surfaces render with a 16 px radius

#### Scenario: Negative value
- **WHEN** `corner_radius = -3` is configured
- **THEN** GUI surfaces render with square (0 px) corners

#### Scenario: Fractional value inside range
- **WHEN** `corner_radius = 4.5` is configured
- **THEN** GUI surfaces render with a 4.5 px radius

### Requirement: One radius applies to all GUI surfaces
The configured radius SHALL apply uniformly to every rounded-able GUI surface: panes, tabs, settings controls, modals, overlays, popovers, buttons, inputs, list rows and chips. No GUI surface SHALL use a different radius, and no per-element radius setting SHALL exist.

#### Scenario: Overlays and settings share the radius
- **GIVEN** `corner_radius = 8` is configured
- **WHEN** the user opens the Quick Switcher, the Ex command bar and the Settings window
- **THEN** each of their containers, inputs and buttons has 8 px corners

### Requirement: Text-canvas marks and window frame are excluded
The corner radius SHALL NOT change marks painted inside the text canvas: the cursor, the selection, proofing underlines, comment highlights, inline code and code block backgrounds, and table borders. It SHALL NOT change the native macOS window frame.

#### Scenario: Selection stays square
- **GIVEN** `corner_radius = 8` is configured
- **WHEN** the user selects text spanning several lines in the editor
- **THEN** the selection highlight is drawn with square corners

### Requirement: Corner radius is editable in Settings
The Appearance tab in Settings SHALL show the current corner radius and SHALL provide decrease and increase controls that change it in 1 px steps within the supported range.

#### Scenario: Increase from default
- **GIVEN** the corner radius is 0
- **WHEN** the user clicks the increase control in Settings › Appearance
- **THEN** the displayed value becomes 1 px

#### Scenario: Cannot go below zero
- **GIVEN** the corner radius is 0
- **WHEN** the user clicks the decrease control
- **THEN** the value stays at 0 px

#### Scenario: Cannot exceed maximum
- **GIVEN** the corner radius is 16
- **WHEN** the user clicks the increase control
- **THEN** the value stays at 16 px

### Requirement: Settings changes apply live and persist
A corner radius change made in Settings SHALL take effect in all open windows without a restart. It SHALL be saved to the `[appearance]` table of `config.toml` so it survives relaunch.

#### Scenario: Live update across windows
- **GIVEN** two editor windows are open
- **WHEN** the user raises the corner radius to 6 in Settings
- **THEN** both windows re-render with 6 px corners without a restart

#### Scenario: Persisted across relaunch
- **WHEN** the user sets the corner radius to 6 in Settings and relaunches the app
- **THEN** `config.toml` contains `corner_radius = 6.0` under `[appearance]` and the app starts with 6 px corners
