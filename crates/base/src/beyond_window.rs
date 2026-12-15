//! Popup layers that extend past their window.
//!
//! Upstream shows a `deferred` layer beyond its window under GPUI Fast. This
//! fork runs on official GPUI 0.3.0, where a layer always stays in its window,
//! so the helpers are no-ops kept to leave upstream call sites unchanged.

use gpui::{App, Bounds, Deferred, Global, Pixels, Window};

struct PopupsBeyondWindow(bool);

impl Global for PopupsBeyondWindow {}

/// Whether menus, popovers, tooltips and other anchored popups may extend past
/// their window. `true` unless the application turned it off.
pub fn popups_beyond_window(cx: &App) -> bool {
    cx.try_global::<PopupsBeyondWindow>()
        .is_none_or(|setting| setting.0)
}

/// Sets whether anchored popups may extend past their window, for the whole
/// application, and redraws its windows.
pub fn set_popups_beyond_window(enabled: bool, cx: &mut App) {
    if popups_beyond_window(cx) == enabled {
        return;
    }
    cx.set_global(PopupsBeyondWindow(enabled));
    cx.refresh_windows();
}

/// Lets a popup layer extend past its window.
pub(crate) trait ExtendBeyondWindow {
    /// Shows the layer beyond its window where the engine and platform can
    /// and the application allows it, in the window elsewhere.
    fn extend_beyond_window(self, cx: &App) -> Self;
}

impl ExtendBeyondWindow for Deferred {
    fn extend_beyond_window(self, _: &App) -> Self {
        self
    }
}

/// While a layer shown beyond its window prepaints: the area it may be placed
/// in, in window coordinates. Always `None` on official GPUI.
pub(crate) fn beyond_window_area(_: &Window) -> Option<Bounds<Pixels>> {
    None
}
