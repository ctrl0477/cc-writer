//! Deterministic Side Pane visibility & resizing state machine.
//!
//! Implements the side pane visibility lifecycle:
//! - `Hidden` (default; zero visual footprint)
//! - `EdgeHoverOpen` (edge hot zone reveals; cursor exit auto-hides with debounce)
//! - `CommandPinned` (opened by Vim command; stays open while editing until either
//!   cursor enters and then leaves the pane, OR the Vim command runs again to close)

/// Default symmetrical width for Left (Library) and Right (Tools) panes (4px grid).
pub const DEFAULT_PANE_WIDTH_PX: f32 = 320.0;
/// Previous default pane width before the 320px bump (used to migrate untouched `state.toml`).
pub const LEGACY_DEFAULT_PANE_WIDTH_PX: f32 = 280.0;
pub const MIN_PANE_WIDTH_PX: f32 = 200.0;
pub const MAX_PANE_WIDTH_PX: f32 = 520.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneSide {
    Left,
    Right,
}

/// Top tabs inside the Right Tools pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RightTab {
    #[default]
    Proof,
    Comments,
    Archive,
    Stats,
}

impl RightTab {
    pub const ALL: [RightTab; 4] = [
        RightTab::Proof,
        RightTab::Comments,
        RightTab::Archive,
        RightTab::Stats,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            RightTab::Proof => "Proof",
            RightTab::Comments => "Comments",
            RightTab::Archive => "Archive",
            RightTab::Stats => "Stats",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            RightTab::Proof => RightTab::Comments,
            RightTab::Comments => RightTab::Archive,
            RightTab::Archive => RightTab::Stats,
            RightTab::Stats => RightTab::Proof,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            RightTab::Proof => RightTab::Stats,
            RightTab::Comments => RightTab::Proof,
            RightTab::Archive => RightTab::Comments,
            RightTab::Stats => RightTab::Archive,
        }
    }
}

/// Deterministic visibility state for a side pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaneVisibility {
    #[default]
    Hidden,
    EdgeHoverOpen {
        pointer_inside: bool,
    },
    CommandPinned {
        /// Becomes `true` once the pointer actually enters the command-pinned pane.
        /// Thereafter, leaving the pane transitions into debounced auto-hide.
        pointer_entered: bool,
        pointer_inside: bool,
    },
}

/// Input events driving [`PaneController`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneEvent {
    PointerEnteredHotZone,
    PointerEnteredPane,
    PointerLeftPane,
    HideTimerElapsed,
    /// Toggle visibility via Vim command (e.g. `:library`, or `:proof` when already on Proof).
    ToggleByCommand,
    /// Explicitly ensure the pane is open and command-pinned (e.g. switching to a different Right tab).
    OpenByCommand,
    /// Explicitly hide the pane.
    CloseExplicit,
    ResizeStart,
    ResizeEnd,
}

/// Timer side-effect requested by [`PaneController::apply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneEffect {
    None,
    ScheduleHide,
    CancelHide,
}

/// Pure, unit-testable controller for a single side pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneController {
    pub side: PaneSide,
    pub visibility: PaneVisibility,
    pub width_px: f32,
    pub is_resizing: bool,
    /// Suppress auto-hide while the user is interacting with an inline input or dropdown inside the pane.
    pub interaction_lock: bool,
}

impl PaneController {
    pub fn new(side: PaneSide, initial_width_px: f32) -> Self {
        Self {
            side,
            visibility: PaneVisibility::Hidden,
            width_px: clamp_pane_width(initial_width_px, None),
            is_resizing: false,
            interaction_lock: false,
        }
    }

    pub fn is_visible(&self) -> bool {
        !matches!(self.visibility, PaneVisibility::Hidden)
    }

    pub fn pointer_inside(&self) -> bool {
        matches!(
            self.visibility,
            PaneVisibility::EdgeHoverOpen {
                pointer_inside: true
            } | PaneVisibility::CommandPinned {
                pointer_inside: true,
                ..
            }
        )
    }

    pub fn set_width(&mut self, width_px: f32, window_width_px: Option<f32>) {
        self.width_px = clamp_pane_width(width_px, window_width_px);
    }

    pub fn set_interaction_lock(&mut self, locked: bool) -> PaneEffect {
        self.interaction_lock = locked;
        if locked {
            return PaneEffect::CancelHide;
        }
        // If lock is released while pointer is already outside an auto-hide-eligible pane, schedule hide.
        match self.visibility {
            PaneVisibility::EdgeHoverOpen {
                pointer_inside: false,
            }
            | PaneVisibility::CommandPinned {
                pointer_entered: true,
                pointer_inside: false,
            } if !self.is_resizing => PaneEffect::ScheduleHide,
            _ => PaneEffect::None,
        }
    }

    /// Apply an event and return any timer side-effect for the host UI.
    pub fn apply(&mut self, event: PaneEvent) -> PaneEffect {
        match event {
            PaneEvent::PointerEnteredHotZone => match self.visibility {
                PaneVisibility::Hidden => {
                    self.visibility = PaneVisibility::EdgeHoverOpen {
                        pointer_inside: true,
                    };
                    PaneEffect::CancelHide
                }
                PaneVisibility::EdgeHoverOpen { .. } => {
                    self.visibility = PaneVisibility::EdgeHoverOpen {
                        pointer_inside: true,
                    };
                    PaneEffect::CancelHide
                }
                PaneVisibility::CommandPinned { .. } => {
                    self.visibility = PaneVisibility::CommandPinned {
                        pointer_entered: true,
                        pointer_inside: true,
                    };
                    PaneEffect::CancelHide
                }
            },
            PaneEvent::PointerEnteredPane => match self.visibility {
                PaneVisibility::Hidden => PaneEffect::None,
                PaneVisibility::EdgeHoverOpen { .. } => {
                    self.visibility = PaneVisibility::EdgeHoverOpen {
                        pointer_inside: true,
                    };
                    PaneEffect::CancelHide
                }
                PaneVisibility::CommandPinned { .. } => {
                    self.visibility = PaneVisibility::CommandPinned {
                        pointer_entered: true,
                        pointer_inside: true,
                    };
                    PaneEffect::CancelHide
                }
            },
            PaneEvent::PointerLeftPane => match self.visibility {
                PaneVisibility::Hidden => PaneEffect::None,
                PaneVisibility::EdgeHoverOpen { .. } => {
                    self.visibility = PaneVisibility::EdgeHoverOpen {
                        pointer_inside: false,
                    };
                    if self.is_resizing || self.interaction_lock {
                        PaneEffect::None
                    } else {
                        PaneEffect::ScheduleHide
                    }
                }
                PaneVisibility::CommandPinned {
                    pointer_entered, ..
                } => {
                    self.visibility = PaneVisibility::CommandPinned {
                        pointer_entered,
                        pointer_inside: false,
                    };
                    if pointer_entered && !self.is_resizing && !self.interaction_lock {
                        PaneEffect::ScheduleHide
                    } else {
                        PaneEffect::None
                    }
                }
            },
            PaneEvent::HideTimerElapsed => {
                if self.is_resizing || self.interaction_lock {
                    return PaneEffect::None;
                }
                match self.visibility {
                    PaneVisibility::EdgeHoverOpen {
                        pointer_inside: false,
                    }
                    | PaneVisibility::CommandPinned {
                        pointer_entered: true,
                        pointer_inside: false,
                    } => {
                        self.visibility = PaneVisibility::Hidden;
                    }
                    _ => {}
                }
                PaneEffect::None
            }
            PaneEvent::ToggleByCommand => {
                if self.is_visible() {
                    self.visibility = PaneVisibility::Hidden;
                    self.interaction_lock = false;
                    PaneEffect::CancelHide
                } else {
                    self.visibility = PaneVisibility::CommandPinned {
                        pointer_entered: false,
                        pointer_inside: false,
                    };
                    PaneEffect::CancelHide
                }
            }
            PaneEvent::OpenByCommand => {
                self.visibility = PaneVisibility::CommandPinned {
                    pointer_entered: false,
                    pointer_inside: false,
                };
                PaneEffect::CancelHide
            }
            PaneEvent::CloseExplicit => {
                self.visibility = PaneVisibility::Hidden;
                self.interaction_lock = false;
                PaneEffect::CancelHide
            }
            PaneEvent::ResizeStart => {
                self.is_resizing = true;
                PaneEffect::CancelHide
            }
            PaneEvent::ResizeEnd => {
                self.is_resizing = false;
                match self.visibility {
                    PaneVisibility::EdgeHoverOpen {
                        pointer_inside: false,
                    }
                    | PaneVisibility::CommandPinned {
                        pointer_entered: true,
                        pointer_inside: false,
                    } if !self.interaction_lock => PaneEffect::ScheduleHide,
                    _ => PaneEffect::None,
                }
            }
        }
    }
}

/// Clamp a pane width to ergonomic bounds, respecting the current window width if known.
pub fn clamp_pane_width(width_px: f32, window_width_px: Option<f32>) -> f32 {
    let dynamic_max = window_width_px
        .map(|w| (w * 0.45).clamp(MIN_PANE_WIDTH_PX, MAX_PANE_WIDTH_PX))
        .unwrap_or(MAX_PANE_WIDTH_PX);
    width_px.clamp(MIN_PANE_WIDTH_PX, dynamic_max)
}
