//! Registers native elements without accepting a second description of their state.
use gpui::{Element, Hitbox, InteractiveElement, IntoElement, SharedString};

#[doc(hidden)]
#[doc(hidden)]
pub type ObservedElement<E> = E;

/// Registers an existing element for UI queries. Its native accessibility
/// properties are read automatically; there are no test-only property setters.
///
/// Test-only values cannot override the native control:
/// ```compile_fail
/// use gpui::{div, prelude::*};
/// use gpui_base::TestSupportExt;
/// div().id("input").test_support().test_props(|props| props.value("invented"));
/// ```
pub trait TestSupportExt:
    Element<PrepaintState = Option<Hitbox>> + InteractiveElement + Sized
{
    /// With `test-support`, observes the element without adding a layout node.
    /// Otherwise returns the original element with its exact native type.
    /// Call before `track_focus` so the actual focus binding can be observed.
    /// Querying focus on a focus-capable element with a missed binding panics.
    fn test_support(self) -> ObservedElement<Self> {
        {
            self
        }
    }
}
impl<E: Element<PrepaintState = Option<Hitbox>> + InteractiveElement> TestSupportExt for E {}

#[doc(hidden)]
#[doc(hidden)]
pub type ObservedTextElement<E> = E;

/// Records the text an element displays, for text queries in UI tests.
/// Text components call it with the text they render, so plain text needs
/// no element id.
pub trait TestTextExt: IntoElement + Sized {
    /// With `test-support`, records `text` each time the element paints.
    /// Otherwise returns the element it builds.
    fn test_text(self, text: impl Into<SharedString>) -> ObservedTextElement<Self::Element> {
        {
            let _ = text;
            self.into_element()
        }
    }

    /// Like [`Self::test_text`] for an image's alternative text, which
    /// stands in for what the element draws.
    fn test_alt_text(self, text: impl Into<SharedString>) -> ObservedTextElement<Self::Element> {
        {
            let _ = text;
            self.into_element()
        }
    }
}
impl<E: IntoElement> TestTextExt for E {}
