use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Size,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    kbd::ShortcutHint,
    tooltip::Tooltip,
};
use gpui_kit::{AnyView, App, Hsla, ParentElement as _, Styled as _, Window, div, rems};

use crate::{buttons::action_button, palette};

pub(super) fn toolbar_button_style(cx: &App) -> ButtonCustomVariant {
    let palette = palette::get(cx);
    ButtonCustomVariant::new(cx)
        .foreground(palette.icon)
        .hover(palette.hover)
        .active(palette.active)
}

pub(super) fn editor_separator_color(cx: &App) -> Hsla {
    palette::get(cx).separator
}

pub(super) fn bordered_action_button(id: &'static str, label: &'static str, cx: &App) -> Button {
    action_button(id, cx)
        .with_size(Size::XSmall)
        .border_1()
        .border_color(cx.theme().border.opacity(0.5))
        .px_3()
        .label(label)
}

pub(super) fn search_tooltip(
    label: &'static str,
    keys: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    Tooltip::element(move |_, _| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(label)
            .child(ShortcutHint::new(keys.split('+')).text_size(rems(0.53125)))
    })
    .build(window, cx)
}

#[derive(Clone, Copy)]
pub(super) enum BodyAction {
    Undo,
    Redo,
    CollapseAll,
    ExpandAll,
    CollapseScope,
    ExpandScope,
    Search,
    Replace,
    Open,
    Revert,
    Repair,
    Indent,
    Convert,
    Download,
}

impl BodyAction {
    pub(super) const EDITING: [Self; 8] = [
        Self::Undo,
        Self::Redo,
        Self::CollapseAll,
        Self::ExpandAll,
        Self::CollapseScope,
        Self::ExpandScope,
        Self::Search,
        Self::Replace,
    ];

    pub(super) fn requires_editing(self) -> bool {
        matches!(
            self,
            Self::Undo
                | Self::Redo
                | Self::Replace
                | Self::Open
                | Self::Revert
                | Self::Repair
                | Self::Indent
                | Self::Convert
        )
    }

    pub(super) fn button(self, cx: &App) -> Button {
        use BodyAction::*;
        let (label, svg): (&'static str, Option<&'static [u8]>) = match self {
            Undo => (
                "Undo",
                Some(include_bytes!("../../../assets/icons/undo.svg")),
            ),
            Redo => (
                "Redo",
                Some(include_bytes!("../../../assets/icons/redo.svg")),
            ),
            CollapseAll => (
                "Collapse all scopes",
                Some(include_bytes!("../../../assets/icons/collapse-all.svg")),
            ),
            ExpandAll => (
                "Expand all scopes",
                Some(include_bytes!("../../../assets/icons/expand-all.svg")),
            ),
            CollapseScope => (
                "Collapse current scope",
                Some(include_bytes!("../../../assets/icons/collapse.svg")),
            ),
            ExpandScope => (
                "Expand current scope",
                Some(include_bytes!("../../../assets/icons/expand.svg")),
            ),
            Search => (
                "Search body",
                Some(include_bytes!("../../../assets/icons/search.svg")),
            ),
            Replace => (
                "Replace in body",
                Some(include_bytes!("../../../assets/icons/replace.svg")),
            ),
            Open => (
                "Open file",
                Some(include_bytes!("../../../assets/icons/open.svg")),
            ),
            Revert => (
                "Revert body",
                Some(include_bytes!("../../../assets/icons/revert.svg")),
            ),
            Repair => (
                "Repair JSON",
                Some(include_bytes!("../../../assets/icons/build.svg")),
            ),
            Indent => (
                "Indent",
                Some(include_bytes!("../../../assets/icons/reformat-code.svg")),
            ),
            Convert => ("Convert to JSON", None),
            Download => (
                "Download file",
                Some(include_bytes!("../../../assets/icons/download.svg")),
            ),
        };
        let button = action_button(label, cx)
            .with_size(Size::Small)
            .custom(toolbar_button_style(cx))
            .accessibility_label(label)
            .tooltip(label);
        match svg {
            Some(svg) => button.icon(gpui_kit::component::Icon::default().data(svg)),
            None => button.child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(rems(0.5625))
                    .child("JSON"),
            ),
        }
    }
}
