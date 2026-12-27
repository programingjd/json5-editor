mod caret_anchored;
mod completion_menu;
mod diagnostic_popover;
mod hover_popover;

pub(crate) use caret_anchored::*;
pub(crate) use completion_menu::*;
pub(crate) use diagnostic_popover::*;
pub(crate) use hover_popover::*;

use std::ops::Range;

use gpui::{
    App, Div, ElementId, HighlightStyle, InteractiveElement as _, SharedString, Stateful,
    Styled as _, div,
};
use gpui_base::SelectableText;

use crate::{ActiveTheme, ThemeStyled as _};

/// Selectable popover text, with its `code` spans set off by a background instead of backticks.
fn popover_text(id: impl Into<ElementId>, message: &SharedString, cx: &App) -> SelectableText {
    let (text, code) = code_spans(message);
    let style = HighlightStyle {
        background_color: Some(cx.theme().accent),
        ..Default::default()
    };
    SelectableText::new(id, text).highlights(code.into_iter().map(|range| (range, style)))
}

fn code_spans(message: &SharedString) -> (SharedString, Vec<Range<usize>>) {
    if message.matches('`').count() < 2 {
        return (message.clone(), Vec::new());
    }
    let mut text = String::with_capacity(message.len());
    let mut spans = Vec::new();
    let mut rest = message.as_ref();
    while let Some((before, after)) = rest.split_once('`')
        && let Some((code, after)) = after.split_once('`')
    {
        text.push_str(before);
        let start = text.len();
        text.push_str(code);
        if start < text.len() {
            spans.push(start..text.len());
        }
        rest = after;
    }
    text.push_str(rest);
    (text.into(), spans)
}

pub(super) fn editor_popover(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .occlude()
        .popover_style(cx)
        .text_xs()
        .p_1()
}
