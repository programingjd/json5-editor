pub use crate::component_traits::{Collapsible, Disableable, Selectable};
pub use crate::sizing::{Sizable, Size, StyleSized};
use gpui::{
    App, Bounds, BoxShadow, Corners, Edges, FocusHandle, Hsla, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, StyleRefinement, Styled, Window, canvas, div, hsla,
    prelude::FluentBuilder as _, px,
};
pub use gpui_base::{FocusableExt, RoleOverride, StyledExt, box_shadow, h_flex, v_flex};
use std::{cell::RefCell, rc::Rc};

use crate::ActiveTheme as _;

const FOCUS_RING_WIDTH: Pixels = px(3.);
const FOCUS_RING_OPACITY: f32 = 0.5;

const FOCUS_LINE_GAP: f32 = 0.125;

const SURFACE_SHADOW_INK: f32 = 0.1;

const POPOVER_RING_INK: f32 = 0.1;

pub(crate) fn popover_ring(cx: &App) -> Hsla {
    cx.theme().foreground.alpha(POPOVER_RING_INK)
}

pub(crate) fn popover_shadow(ring: Hsla, strength: f32) -> Vec<BoxShadow> {
    let strength = strength.clamp(0., 1.);
    let ink = hsla(0., 0., 0., SURFACE_SHADOW_INK * strength);
    vec![
        // The ring, sitting in the 1px band outside the surface. No blur, so it
        // takes the shader's crisp path rather than the gaussian one.
        BoxShadow::new(px(0.), px(0.), ring.alpha(ring.a * strength))
            .blur_radius(px(0.))
            .spread_radius(px(1.)),
        BoxShadow::new(px(0.), px(4.), ink)
            .blur_radius(px(3.))
            .spread_radius(px(-1.)),
        BoxShadow::new(px(0.), px(2.), ink)
            .blur_radius(px(2.))
            .spread_radius(px(-2.)),
    ]
}

pub trait ThemeStyled: Styled + Sized {
    fn focus_ring_style(self, window: &Window, cx: &App) -> Self
    where
        Self: ParentElement;

    fn popover_style(self, cx: &App) -> Self;

    fn rounded_full_style(self, cx: &App) -> Self {
        self.rounded(cx.theme().radius_full())
    }
}

impl<T: Styled + Sized> ThemeStyled for T {
    fn focus_ring_style(self, window: &Window, cx: &App) -> Self
    where
        Self: ParentElement,
    {
        focus_style(self, FocusLine::Edge, window, cx)
    }

    fn popover_style(self, cx: &App) -> Self {
        let theme = cx.theme();
        // No border: the edge is the ring inside `popover_shadow`, which is how
        // shadcn draws it and the only way the shadow can show through it.
        self.font_family(theme.font_family.clone())
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow(popover_shadow(popover_ring(cx), 1.))
            .rounded(theme.radius)
    }
}

fn border_widths(style: &StyleRefinement, rem_size: Pixels) -> Edges<Pixels> {
    let width = |value: Option<gpui::AbsoluteLength>| {
        value.map(|v| v.to_pixels(rem_size)).unwrap_or_default()
    };
    let widths = &style.border_widths;
    Edges {
        top: width(widths.top),
        bottom: width(widths.bottom),
        left: width(widths.left),
        right: width(widths.right),
    }
}

fn corner_radii(style: &StyleRefinement, rem_size: Pixels) -> Corners<Pixels> {
    let radius = |value: Option<gpui::AbsoluteLength>| {
        value.map(|v| v.to_pixels(rem_size)).unwrap_or_default()
    };
    let radii = &style.corner_radii;
    Corners {
        top_left: radius(radii.top_left),
        top_right: radius(radii.top_right),
        bottom_left: radius(radii.bottom_left),
        bottom_right: radius(radii.bottom_right),
    }
}

fn corner_radii_refinement(radius: Corners<Pixels>) -> StyleRefinement {
    let mut style = StyleRefinement::default();
    style.corner_radii.top_left = Some(radius.top_left.into());
    style.corner_radii.top_right = Some(radius.top_right.into());
    style.corner_radii.bottom_left = Some(radius.bottom_left.into());
    style.corner_radii.bottom_right = Some(radius.bottom_right.into());
    style
}

#[derive(Clone, Copy)]
pub(crate) enum FocusLine {
    Edge,

    Inside(Hsla),

    Outside,
}

/// Whether a control that acts on a click should show that `focus_handle`
/// holds focus: only when the last input was the keyboard, as CSS
/// `:focus-visible` decides for buttons and checkboxes. A click, or the focus
/// a dialog hands its first control when it opens, draws no ring.
///
/// Text fields don't use this. Their ring marks where typing goes, so they
/// show it however they got focus.
pub(crate) fn is_focus_visible(focus_handle: &FocusHandle, window: &Window) -> bool {
    focus_handle.is_focused(window) && window.last_input_was_keyboard()
}

/// Style a focused element as [`ThemeStyled::focus_ring_style`] does, with
/// `line` choosing where a borderless element draws its focus line.
pub(crate) fn focus_style<T: Styled + ParentElement>(
    element: T,
    line: FocusLine,
    window: &Window,
    cx: &App,
) -> T {
    focus_style_in(element, line, None, window, cx)
}

/// As [`focus_style`], with the outside ring painted by `layer` when given.
pub(crate) fn focus_style_in<T: Styled + ParentElement>(
    mut element: T,
    line: FocusLine,
    layer: Option<&FocusRingLayer>,
    window: &Window,
    cx: &App,
) -> T {
    let theme = cx.theme();
    if theme.focus_ring {
        return focus_ring_in(
            element.border_color(theme.ring),
            window,
            theme.ring.alpha(FOCUS_RING_OPACITY),
            layer,
        );
    }

    // The ring is painted outside the border, so a clipping ancestor cuts it
    // off. An application whose layout clips heavily turns it off in the theme
    // and keeps the tinted border, which takes no space.
    let rem_size = window.rem_size();
    if border_widths(element.style(), rem_size).any(|width| *width > Pixels::ZERO) {
        return element.border_color(theme.ring);
    }

    let gap = rem_size * FOCUS_LINE_GAP;
    let (color, inset) = match line {
        FocusLine::Edge => (theme.ring, Pixels::ZERO),
        FocusLine::Inside(color) => (color, gap),
        FocusLine::Outside => (theme.ring, -gap),
    };
    // Shrinking or growing the box by `inset` keeps the line concentric with
    // the element's own corners.
    let radius =
        corner_radii(element.style(), rem_size).map(|value| (*value - inset).max(Pixels::ZERO));
    element.child(
        div()
            .when(cfg!(test), |this| {
                this.debug_selector(|| "focus-ring".into())
            })
            .flex_none()
            .absolute()
            .top(inset)
            .left(inset)
            .right(inset)
            .bottom(inset)
            .border_1()
            .border_color(color)
            .refine_style(&corner_radii_refinement(radius)),
    )
}

/// Paint only the outside band, preserving translucent control backgrounds.
pub(crate) fn focus_ring<T: Styled + ParentElement>(element: T, window: &Window, color: Hsla) -> T {
    focus_ring_in(element, window, color, None)
}

/// As [`focus_ring`], but when `layer` is given the band is painted by that
/// layer's [`FocusRingLayer::overlay`] instead of in place.
pub(crate) fn focus_ring_in<T: Styled + ParentElement>(
    mut element: T,
    window: &Window,
    color: Hsla,
    layer: Option<&FocusRingLayer>,
) -> T {
    let rem_size = window.rem_size();
    let border_widths = border_widths(element.style(), rem_size);
    let radius = corner_radii(element.style(), rem_size).map(|value| *value + FOCUS_RING_WIDTH);
    let inset = FOCUS_RING_WIDTH;
    let top = -(inset + border_widths.top);
    let left = -(inset + border_widths.left);
    let right = -(inset + border_widths.right);
    let bottom = -(inset + border_widths.bottom);

    if let Some(layer) = layer {
        // Only mark where the band goes; the layer paints it later.
        layer.0.borrow_mut().ring = Some((radius, color));
        let slot = layer.0.clone();
        return element.child(
            canvas(
                move |bounds, _, _| slot.borrow_mut().bounds = Some(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .top(top)
            .left(left)
            .right(right)
            .bottom(bottom),
        );
    }

    element.child(
        focus_ring_band(radius, color)
            .top(top)
            .left(left)
            .right(right)
            .bottom(bottom),
    )
}

/// Draw the focus ring just inside the element's edge instead of outside it.
///
/// [`ThemeStyled::focus_ring_style`] paints the ring outside the element, so
/// a clipping ancestor cuts it off. A control that lives in a container with
/// no room to spare -- an accordion header inside its card -- draws the ring
/// inward instead. Its width follows [`crate::Theme::focus_ring`]: the full
/// band when it is on, the 1px edge line when it is off.
pub(crate) fn focus_ring_inside<T: Styled + ParentElement>(
    mut element: T,
    window: &Window,
    cx: &App,
) -> T {
    let theme = cx.theme();
    let radius = corner_radii(element.style(), window.rem_size());
    let (width, color) = if theme.focus_ring {
        (FOCUS_RING_WIDTH, theme.ring.alpha(FOCUS_RING_OPACITY))
    } else {
        (px(1.), theme.ring)
    };
    element.child(
        focus_ring_band(radius, color)
            .border(width)
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.)),
    )
}

fn focus_ring_band(radius: Corners<Pixels>, color: Hsla) -> gpui::Div {
    div()
        .when(cfg!(test), |this| {
            this.debug_selector(|| "focus-ring".into())
        })
        .flex_none()
        .absolute()
        .border(FOCUS_RING_WIDTH)
        .border_color(color)
        .refine_style(&corner_radii_refinement(radius))
}

#[derive(Default)]
struct FocusRingSlot {
    ring: Option<(Corners<Pixels>, Hsla)>,
    bounds: Option<Bounds<Pixels>>,
}

/// Paints a child's outside focus ring above that child's later siblings.
///
/// Elements paint in tree order, so where siblings touch -- the items of a
/// segmented group -- the next item's fill covers the part of the ring that
/// lies over it. A group hands one layer to its items and places
/// [`overlay`](Self::overlay) after them; the focused item marks where its
/// ring goes, and the overlay paints it there once every item is painted.
#[derive(Clone, Default)]
pub(crate) struct FocusRingLayer(Rc<RefCell<FocusRingSlot>>);

impl FocusRingLayer {
    /// The element that paints the ring; place it after the group's items.
    pub(crate) fn overlay(&self) -> impl IntoElement {
        let slot = self.0.clone();
        canvas(
            move |_, window, cx| {
                let slot = slot.borrow();
                let ((radius, color), bounds) = (slot.ring?, slot.bounds?);
                let mut band = focus_ring_band(radius, color)
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .into_any_element();
                band.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                Some(band)
            },
            |_, band, window, cx| {
                if let Some(mut band) = band {
                    band.paint(window, cx);
                }
            },
        )
        .absolute()
        .size_0()
    }
}
