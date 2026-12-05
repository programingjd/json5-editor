//! Unfocused-window cursor synchronization for browser hosts.
//!
//! `gpui` skips `Platform::set_cursor_style` when `Window::is_window_hovered()` is false, and on
//! `wasm32-unknown-unknown` `is_window_hovered()` falls back to `is_window_active()` (`document.hasFocus()`).
//! Tracking cursor hitboxes during mouse moves lets hover cursors keep updating even while the
//! browser window does not hold OS focus.

use std::cell::Cell;

use gpui::{
    AnyElement, App, Bounds, CursorStyle, DispatchPhase, Element, ElementId, Global,
    GlobalElementId, Hitbox, InspectorElementId, InteractiveElement, Interactivity, IntoElement,
    LayoutId, MouseExitEvent, MouseMoveEvent, ParentElement, Pixels, Position,
    StatefulInteractiveElement, Style, StyleRefinement, Styled, Window, accesskit,
};

#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function setUnfocusedCursor(cursor) {
    const body = globalThis.document?.body;
    if (body) {
        body.style.cursor = cursor;
    }
}
"#)]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = setUnfocusedCursor)]
    fn set_unfocused_body_cursor(cursor: &str);
}

#[derive(Default)]
struct UnfocusedCursorState {
    pending: Cell<Option<CursorStyle>>,
    last_css: Cell<Option<&'static str>>,
}

impl Global for UnfocusedCursorState {}

pub(crate) fn init(cx: &mut App) {
    if !cx.has_global::<UnfocusedCursorState>() {
        cx.set_global(UnfocusedCursorState::default());
    }
}

fn css_cursor_name(style: CursorStyle) -> &'static str {
    match style {
        CursorStyle::Arrow => "default",
        CursorStyle::IBeam => "text",
        CursorStyle::Crosshair => "crosshair",
        CursorStyle::ClosedHand => "grabbing",
        CursorStyle::OpenHand => "grab",
        CursorStyle::PointingHand => "pointer",
        CursorStyle::ResizeLeft | CursorStyle::ResizeRight | CursorStyle::ResizeLeftRight => {
            "ew-resize"
        }
        CursorStyle::ResizeUp | CursorStyle::ResizeDown | CursorStyle::ResizeUpDown => {
            "ns-resize"
        }
        CursorStyle::ResizeUpLeftDownRight => "nesw-resize",
        CursorStyle::ResizeUpRightDownLeft => "nwse-resize",
        CursorStyle::ResizeColumn => "col-resize",
        CursorStyle::ResizeRow => "row-resize",
        CursorStyle::IBeamCursorForVerticalLayout => "vertical-text",
        CursorStyle::OperationNotAllowed => "not-allowed",
        CursorStyle::DragLink => "alias",
        CursorStyle::DragCopy => "copy",
        CursorStyle::ContextualMenu => "context-menu",
    }
}

/// Root-mounted layer that resets pending unfocused cursor state before capture listeners run.
pub(crate) struct UnfocusedCursorLayer;

/// Deferred-max layer that commits the resolved unfocused cursor at the end of capture dispatch.
pub(crate) struct UnfocusedCursorCommitLayer;

fn empty_overlay_layout(window: &mut Window, cx: &mut App) -> LayoutId {
    window.request_layout(
        Style {
            position: Position::Absolute,
            ..Style::default()
        },
        [],
        cx,
    )
}

impl IntoElement for UnfocusedCursorLayer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for UnfocusedCursorLayer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("window-unfocused-cursor".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (empty_overlay_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        init(cx);
        if window.is_window_active()
            && let Some(state) = cx.try_global::<UnfocusedCursorState>()
        {
            state.last_css.set(None);
        }

        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let Some(state) = cx.try_global::<UnfocusedCursorState>() else {
                return;
            };
            state.pending.set(None);
            if window.is_window_active() {
                state.last_css.set(None);
            }
        });

        window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || window.is_window_active() {
                return;
            }
            let Some(state) = cx.try_global::<UnfocusedCursorState>() else {
                return;
            };
            state.pending.set(None);
            if state.last_css.get() != Some("default") {
                state.last_css.set(Some("default"));
                set_unfocused_body_cursor("default");
            }
        });
    }
}

impl IntoElement for UnfocusedCursorCommitLayer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for UnfocusedCursorCommitLayer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("window-unfocused-cursor-commit".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (empty_overlay_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        init(cx);
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || window.is_window_active() {
                return;
            }
            let Some(state) = cx.try_global::<UnfocusedCursorState>() else {
                return;
            };
            let pending = state.pending.replace(None);
            let style = cx
                .active_drag_cursor_style()
                .or(pending)
                .unwrap_or(CursorStyle::Arrow);
            let css = css_cursor_name(style);
            if state.last_css.get() != Some(css) {
                state.last_css.set(Some(css));
                set_unfocused_body_cursor(css);
            }
        });
    }
}

/// Registers a hovered hitbox's cursor style so [`UnfocusedCursorLayer`] applies it while unfocused.
pub fn register_unfocused_cursor(style: CursorStyle, hitbox: &Hitbox, window: &mut Window) {
    let hitbox = hitbox.clone();
    window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture && !window.is_window_active() && hitbox.is_hovered(window)
        {
            if let Some(state) = cx.try_global::<UnfocusedCursorState>() {
                state.pending.set(Some(style));
            }
        }
    });
}

/// Element wrapper that mirrors `style.mouse_cursor` to [`register_unfocused_cursor`] during paint.
pub struct UnfocusedCursorElement<E> {
    inner: E,
}

/// Extension trait adding unfocused-window cursor synchronization to elements with a hitbox.
pub trait UnfocusedCursorExt: Element<PrepaintState = Option<Hitbox>> + Styled + Sized {
    /// Registers the element's `mouse_cursor` style for unfocused browser cursor updates.
    fn track_unfocused_cursor(self) -> UnfocusedCursorElement<Self> {
        UnfocusedCursorElement { inner: self }
    }
}

impl<E: Element<PrepaintState = Option<Hitbox>> + Styled> UnfocusedCursorExt for E {}

impl<E: Element<PrepaintState = Option<Hitbox>> + Styled> IntoElement
    for UnfocusedCursorElement<E>
{
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl<E: Styled> Styled for UnfocusedCursorElement<E> {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}

impl<E: ParentElement> ParentElement for UnfocusedCursorElement<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}

impl<E: InteractiveElement> InteractiveElement for UnfocusedCursorElement<E> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}

impl<E: Element + StatefulInteractiveElement> StatefulInteractiveElement
    for UnfocusedCursorElement<E>
{
}

impl<E: Element<PrepaintState = Option<Hitbox>> + Styled> Element for UnfocusedCursorElement<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.inner.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner
            .prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Register before painting children so inner elements override container cursors in capture order.
        if let (Some(cursor), Some(hitbox)) = (self.inner.style().mouse_cursor, prepaint.as_ref()) {
            register_unfocused_cursor(cursor, hitbox, window);
        }
        self.inner
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }

    fn a11y_role(&self) -> Option<gpui::Role> {
        self.inner.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.inner.write_a11y_info(node);
    }

    fn a11y_synthetic_children(
        &mut self,
        prepaint: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder,
    ) {
        self.inner.a11y_synthetic_children(prepaint, builder);
    }
}
