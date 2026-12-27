use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Size,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    input::{Input, InputState},
    menu::PopupMenuItem,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, Div, ElementId, Entity, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems, SharedString,
    Styled as _, Transformation, Window, anchored, deferred, div, percentage, point,
    prelude::FluentBuilder as _, px, rems, rgb, svg,
};

use crate::palette;

const FIELD_ACTION: &str = "request-field-action";
const CHECK_ICON: &[u8] = include_bytes!("../../../assets/icons/check.svg");
const INHERITED_ICON: &[u8] =
    include_bytes!("../../../assets/icons/inherited-attribute-overlay.svg");
const FORCE_REFRESH_ICON: &[u8] = include_bytes!("../../../assets/icons/force-refresh.svg");
const INHERITANCE_ICON_COLOR: u32 = 0xb08e90;
pub(super) const ARCHIVE_ICON: &[u8] = br##"<!-- Copyright 2000-2022 JetBrains s.r.o. and contributors. Use of this source code is governed by the Apache 2.0 license. -->
<svg width="16" height="16" viewBox="0 0 16 16" fill="none" xmlns="http://www.w3.org/2000/svg">
<rect x="2.5" y="2.5" width="11" height="11" rx="1.5" stroke="currentColor"/>
<rect x="6" y="4" width="2" height="2" rx="0.5" fill="currentColor"/>
<rect x="6" y="8" width="2" height="2" rx="0.5" fill="currentColor"/>
<rect x="8" y="10" width="2" height="2" rx="0.5" fill="currentColor"/>
<rect x="8" y="6" width="2" height="2" rx="0.5" fill="currentColor"/>
</svg>"##;

pub(super) fn action_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let palette = palette::get(cx);
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .hover(palette.hover)
                .active(palette.active),
        )
        .cursor_pointer()
}

pub(super) fn small_icon(data: &'static [u8], color: Hsla) -> Icon {
    Icon::default()
        .data(data)
        .with_size(Size::Small)
        .text_color(color)
}

pub(super) fn disclosure_icon(expanded: bool) -> Icon {
    Icon::default().data(if expanded {
        include_bytes!("../../../assets/icons/chevron-down.svg").as_slice()
    } else {
        include_bytes!("../../../assets/icons/chevron-right.svg").as_slice()
    })
}

pub(super) fn inherited_icon() -> Div {
    // JetBrains inheritedAttributeOverlay.svg places its 7x8 arrow at (0..7, 0..8)
    // inside a 16x16 viewBox; scale and offset it to sit centered in a Small (14px) box.
    div()
        .relative()
        .size_3p5()
        .flex_none()
        .overflow_hidden()
        .child(
            svg()
                .data(INHERITED_ICON)
                .absolute()
                .top(rems(0.09375))
                .left(rems(0.1367))
                .size(rems(1.375))
                .text_color(rgb(INHERITANCE_ICON_COLOR)),
        )
}

pub(super) fn reset_icon() -> Icon {
    small_icon(FORCE_REFRESH_ICON, rgb(INHERITANCE_ICON_COLOR).into())
}

pub(super) fn archive_icon(size: Rems, color: Hsla) -> Div {
    div()
        .size(size)
        .flex_none()
        .child(svg().data(ARCHIVE_ICON).size(size).text_color(color))
}

pub(super) fn inheritance_button(
    id: impl Into<ElementId>,
    inherited: bool,
    override_label: &'static str,
    reset_label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let (tooltip, label) = if inherited {
        (
            "Inherited from defaults. Click to override.",
            override_label,
        )
    } else {
        ("Reset to default", reset_label)
    };
    action_button(id, cx)
        .with_size(Size::Small)
        .size_6()
        .p_0()
        .flex_none()
        .tooltip(tooltip)
        .accessibility_label(label)
        .map(|button| {
            if inherited {
                button.child(inherited_icon())
            } else {
                button.icon(reset_icon())
            }
        })
        .on_click(on_click)
}

pub(super) fn checked_menu_item(label: &'static str, checked: bool) -> PopupMenuItem {
    let item = PopupMenuItem::new(label).checked(checked);
    if checked {
        item.icon(Icon::default().data(CHECK_ICON))
    } else {
        item
    }
}

pub(super) fn field_input(state: &Entity<InputState>, label: impl Into<SharedString>) -> Input {
    Input::new(state)
        .with_size(Size::Small)
        .appearance(false)
        .bordered(false)
        .aria_label(label)
        .px_2()
        .w_full()
}

const BUSY_SPINNER_TRACK_SVG: &[u8] = br#"<svg width="14" height="14" viewBox="0 0 14 14" fill="none" xmlns="http://www.w3.org/2000/svg"><circle cx="7" cy="7" r="6" stroke="white" stroke-width="2"/></svg>"#;
const BUSY_SPINNER_ARC_SVG: &[u8] = br#"<svg width="14" height="14" viewBox="0 0 14 14" fill="none" xmlns="http://www.w3.org/2000/svg"><path d="M2.757 2.757A6 6 0 0 1 11.243 2.757" stroke="white" stroke-width="2"/></svg>"#;

pub(super) fn busy_spinner(id: &'static str, size: Pixels, color: Hsla, cx: &App) -> AnyElement {
    let track = Icon::default()
        .data(BUSY_SPINNER_TRACK_SVG)
        .with_size(Size::Size(size))
        .text_color(cx.theme().border);
    let arc = Icon::default()
        .data(BUSY_SPINNER_ARC_SVG)
        .with_size(Size::Size(size))
        .text_color(color);
    let arc = if crate::client::should_reduce_motion(cx) {
        arc.into_any_element()
    } else {
        arc.with_animation(
            id,
            Animation::new(Duration::from_millis(800)).repeat(),
            |this, delta| this.transform(Transformation::rotate(percentage(delta))),
        )
        .into_any_element()
    };
    div()
        .relative()
        .size(size)
        .flex_none()
        .child(div().absolute().inset_0().child(track))
        .child(div().absolute().inset_0().child(arc))
        .into_any_element()
}

pub(super) fn modal_overlay_with_priority(
    backdrop_id: &'static str,
    priority: usize,
    dialog: impl IntoElement,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let viewport = window.viewport_size();
    let backdrop = div()
        .id(backdrop_id)
        .w(viewport.width)
        .h(viewport.height)
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .bg(cx.theme().muted.opacity(0.75))
        .child(dialog);
    deferred(anchored().position(point(px(0.), px(0.))).child(backdrop))
        .with_priority(priority)
        .into_any_element()
}

pub(super) fn modal_overlay(
    backdrop_id: &'static str,
    dialog: impl IntoElement,
    window: &Window,
    cx: &App,
) -> AnyElement {
    modal_overlay_with_priority(backdrop_id, 2, dialog, window, cx)
}

pub(super) fn field_button(id: impl Into<ElementId>, cx: &App) -> Button {
    Button::new(id)
        .custom(ButtonCustomVariant::new(cx))
        .cursor_pointer()
        .group(FIELD_ACTION)
}

/// The strongest color of the mode, which shows on the background of any theme.
fn field_action_hover_color(cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() { 0xffffff } else { 0 }).into()
}

pub(super) fn field_button_icon(
    data: &[u8],
    size: Rems,
    color: Hsla,
    enabled: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let hover_color = field_action_hover_color(cx);
    svg()
        .data(data)
        .id("field-button-icon")
        .size(size)
        .text_color(color)
        .when(enabled, |icon| {
            icon.group_hover(FIELD_ACTION, move |style| style.text_color(hover_color))
        })
}

pub(super) fn field_button_label(label: &'static str, color: Hsla, cx: &App) -> Div {
    div()
        .relative()
        .child(
            div()
                .id("field-button-label")
                .text_color(color)
                .group_hover(FIELD_ACTION, |style| style.opacity(0.0))
                .child(label),
        )
        .child(
            div()
                .id("field-button-hover-label")
                .absolute()
                .inset_0()
                .opacity(0.0)
                .group_hover(FIELD_ACTION, |style| style.opacity(1.0))
                .text_color(field_action_hover_color(cx))
                .child(label),
        )
}
