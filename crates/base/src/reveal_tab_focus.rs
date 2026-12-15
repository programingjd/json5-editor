//! Reveal keyboard focus using the same dispatch path as the key bindings.
//! GPUI exposes a focus handle but not its layout bounds. The innermost
//! control supplies those bounds, then scroll owners adjust them inside out.
//! Keep this separate from prepaint autoscroll requests for selections/carets.

use std::{any::TypeId, cell::Cell, rc::Rc};

use crate::{ScrollbarAxis, ScrollbarHandle};
use gpui::{
    Action, App, Bounds, DispatchPhase, InteractiveElement, Pixels, Subscription, Window, px,
};

/// Compare focus across one navigation key dispatch, including bindings,
/// raw key handlers that stop propagation and Root's unfocused Tab fallback.
/// Keyboard modality alone would also catch later programmatic focus changes.
pub(crate) fn observe_navigation(window: &Window, cx: &mut App) -> Subscription {
    let handle = window.window_handle();
    let generation = Rc::new(Cell::new(0_u64));
    cx.intercept_keystrokes(move |event, window, cx| {
        if window.window_handle() != handle {
            return;
        }
        // More than one key can be dispatched before deferred effects run.
        // Only the last dispatch can still own the resulting focus.
        let current = generation.get().wrapping_add(1);
        generation.set(current);
        let key = &event.keystroke;
        let mods = key.modifiers;
        if mods.control
            || mods.alt
            || mods.platform
            || mods.function
            || !matches!(
                key.key.as_str(),
                "tab" | "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown"
            )
        {
            return;
        }

        let generation = generation.clone();
        let before = window.focused(cx).map(|focus| focus.downgrade());
        window.defer(cx, move |window, cx| {
            if generation.get() == current
                && window.last_input_was_keyboard()
                && let Some(focus) = window.focused(cx)
                && before.as_ref().is_none_or(|previous| previous != &focus)
            {
                focus.dispatch_action(&RevealFocus::default(), window, cx);
            }
        });
    })
}

#[derive(Clone, Copy, PartialEq)]
struct Target {
    bounds: Bounds<Pixels>,
    clip: Bounds<Pixels>,
}

// This message lives for one synchronous dispatch. Listeners and their
// geometry live in GPUI's painted tree, including reused cached subtrees.
#[derive(Action, Clone, Default, PartialEq)]
#[action(no_json, no_register)]
struct RevealFocus(Cell<Option<Target>>);

fn on_reveal(window: &mut Window, f: impl Fn(&RevealFocus, &mut Window) + 'static) {
    window.on_action(
        TypeId::of::<RevealFocus>(),
        move |action, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                f(action.downcast_ref().unwrap(), window);
                cx.propagate();
            }
        },
    );
}

pub(crate) fn control(bounds: Bounds<Pixels>, window: &mut Window) {
    let clip = window.content_mask().bounds;
    on_reveal(window, move |request, _| {
        if request.0.get().is_none() {
            request.0.set(Some(Target { bounds, clip }));
        }
    });
}

/// A native ScrollHandle can report overflow even along a locked axis.
/// Lists scroll vertically. VirtualList owns its own axis and listener.
pub(crate) fn scroll_axes(child: &mut gpui::AnyElement) -> Option<ScrollbarAxis> {
    use gpui::{Div, Overflow, Stateful};
    if let Some(area) = child.downcast_mut::<Stateful<Div>>() {
        let overflow = &area.interactivity().base_style.overflow;
        return match (overflow.x, overflow.y) {
            (Some(Overflow::Scroll), Some(Overflow::Scroll)) => Some(ScrollbarAxis::Both),
            (Some(Overflow::Scroll), _) => Some(ScrollbarAxis::Horizontal),
            (_, Some(Overflow::Scroll)) => Some(ScrollbarAxis::Vertical),
            _ => None,
        };
    }
    if child.downcast_mut::<crate::VirtualList>().is_some() {
        return None;
    }
    Some(ScrollbarAxis::Vertical)
}

pub(crate) fn viewport(window: &mut Window, handle: Rc<dyn ScrollbarHandle>, axis: ScrollbarAxis) {
    on_reveal(window, move |request, window| {
        request.scroll(handle.as_ref(), axis, window);
    });
}

// A scrollbar decoration is a sibling of the content. Only its parent
// participates in key dispatch, so Component attaches the handler there.
impl crate::Scrollbar {
    #[doc(hidden)]
    pub fn bind_scroll_parent<E: InteractiveElement>(
        parent: E,
        handle: Rc<dyn ScrollbarHandle>,
        axis: ScrollbarAxis,
    ) -> E {
        parent.on_action(move |request: &RevealFocus, window, cx| {
            request.scroll(handle.as_ref(), axis, window);
            cx.propagate();
        })
    }
}

impl RevealFocus {
    fn scroll(&self, handle: &dyn ScrollbarHandle, axis: ScrollbarAxis, window: &mut Window) {
        let Some(mut target) = self.0.get() else {
            return;
        };
        let viewport = handle.viewport_bounds();
        // Deferred popups keep the trigger's dispatch ancestors but escape
        // their clipping. Don't move the page underneath such a popup.
        if target.clip.intersect(&viewport) != target.clip {
            return;
        }
        let bounds = target.bounds;
        let offset = handle.offset();
        let mut next = offset;
        let content = handle.content_size();
        if axis.has_horizontal() {
            let dx = reveal_axis_shift(
                bounds.left(),
                bounds.right(),
                viewport.left(),
                viewport.right(),
            );
            next.x =
                (offset.x + dx).clamp((viewport.size.width - content.width).min(px(0.)), px(0.));
        }
        if axis.has_vertical() {
            let dy = reveal_axis_shift(
                bounds.top(),
                bounds.bottom(),
                viewport.top(),
                viewport.bottom(),
            );
            next.y =
                (offset.y + dy).clamp((viewport.size.height - content.height).min(px(0.)), px(0.));
        }
        if next != offset {
            handle.set_offset(next);
            target.bounds.origin += next - offset;
            window.refresh();
        }
        // An outer viewport only needs to reveal the portion visible inside
        // this one, even when the control is larger than the inner viewport.
        target.bounds = target.bounds.intersect(&viewport);
        self.0.set(Some(target));
    }
}

/// Computes the signed scroll-offset shift on one axis needed to bring
/// `[part_start, part_end]` into `[viewport_start, viewport_end]`.
///
/// Parts already within the viewport return `0`. Parts larger than the
/// viewport align their leading edge to `viewport_start`.
fn reveal_axis_shift(
    part_start: Pixels,
    part_end: Pixels,
    viewport_start: Pixels,
    viewport_end: Pixels,
) -> Pixels {
    let viewport_len = viewport_end - viewport_start;
    if viewport_len <= px(0.) {
        return px(0.);
    }
    let before = viewport_start - part_start;
    let after = part_end - viewport_end;
    let part_len = part_end - part_start;
    if before > px(0.) || part_len > viewport_len {
        before
    } else if after > px(0.) {
        -after
    } else {
        px(0.)
    }
}
