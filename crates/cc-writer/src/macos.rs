//! Apple Silicon macOS native window helpers.
//!
//! GPUI 0.2.2 omits `NSWindowStyleMask::NSResizableWindowMask` when `titlebar: None`
//! is passed, which makes windows fixed-size and prevents macOS tiling window managers
//! (such as `yabai` / `yabi`) from resizing or tiling them.
//!
//! Instead, we open windows with a transparent full-size-content-view `TitlebarOptions`
//! and `is_resizable: true` so AppKit exposes a standard resizable `AXStandardWindow`,
//! and hide the three standard window traffic light buttons + titlebar separator here
//! before showing the window.

use gpui::Window;
use objc2_app_kit::{NSTitlebarSeparatorStyle, NSView, NSWindowButton};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Hide the native macOS traffic light buttons and titlebar separator while preserving
/// full `NSWindowStyleMask::Resizable` / `AXStandardWindow` semantics for tiling WMs.
#[allow(unsafe_code)]
pub fn hide_window_chrome(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };

    // SAFETY: `appkit.ns_view` is a live `NSView` owned by GPUI's `MacWindow`
    // and this helper is invoked strictly on the macOS main thread.
    unsafe {
        let ns_view: &NSView = &*(appkit.ns_view.as_ptr() as *const NSView);
        if let Some(ns_window) = ns_view.window() {
            ns_window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
            for button_kind in [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ] {
                if let Some(button) = ns_window.standardWindowButton(button_kind) {
                    button.setHidden(true);
                }
            }
        }
    }
}
