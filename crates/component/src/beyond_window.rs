//! Popup layers that extend past their window.
//!
//! Upstream shows a `deferred` layer beyond its window under GPUI Fast. This
//! fork runs on official GPUI 0.3.0, where a layer always stays in its window,
//! so both helpers are no-ops kept to leave upstream call sites unchanged.

use gpui::{App, Bounds, Deferred, Pixels, Window};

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
