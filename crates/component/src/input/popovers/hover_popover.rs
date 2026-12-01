use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, Element, ElementId, Entity,
    FontWeight, InteractiveElement, IntoElement, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, Pixels, Position, Render, SharedString, Style, StyleRefinement, Styled,
    Window, deferred, div, point, prelude::FluentBuilder as _, px, size,
};

use gpui_base::TestSupportExt as _;

use crate::{
    ActiveTheme as _, StyledExt, ThemeStyled as _,
    input::{EditorState, popovers::render_markdown_state},
    scroll::ScrollableElement as _,
    text::TextViewState,
};

pub struct HoverPopover {
    editor: Entity<EditorState>,

    pub(crate) symbol_range: Range<usize>,
    pub(crate) hover: Rc<lsp_types::Hover>,
}

impl HoverPopover {
    pub fn new(
        editor: Entity<EditorState>,
        symbol_range: Range<usize>,
        hover: &lsp_types::Hover,
        cx: &mut App,
    ) -> Entity<Self> {
        let hover = Rc::new(hover.clone());

        cx.new(|_| Self {
            editor,
            symbol_range,
            hover,
        })
    }
}

impl Render for HoverPopover {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let contents = match self.hover.contents.clone() {
            lsp_types::HoverContents::Scalar(scalar) => match scalar {
                lsp_types::MarkedString::String(s) => s,
                lsp_types::MarkedString::LanguageString(ls) => ls.value,
            },
            lsp_types::HoverContents::Array(arr) => arr
                .into_iter()
                .map(|item| match item {
                    lsp_types::MarkedString::String(s) => s,
                    lsp_types::MarkedString::LanguageString(ls) => ls.value,
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
            lsp_types::HoverContents::Markup(markup) => markup.value,
        };

        Popover::new(
            "hover-popover",
            self.editor.clone(),
            self.symbol_range.clone(),
            contents,
        )
        .into_any_element()
    }
}

pub(crate) struct Popover {
    id: ElementId,
    style: StyleRefinement,
    editor: Entity<EditorState>,
    range: Range<usize>,
    markdown: SharedString,
}

impl Styled for Popover {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Popover {
    pub fn new(
        id: impl Into<ElementId>,
        editor: Entity<EditorState>,
        range: Range<usize>,
        markdown: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            editor,
            range,
            style: StyleRefinement::default(),
            markdown: markdown.into(),
        }
    }

    fn trigger_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let editor = self.editor.read(cx);
        editor.range_to_bounds(&self.range)
    }
}

impl IntoElement for Popover {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Requests an out-of-flow placeholder layout so floating popovers do not
/// participate in parent flex sizing or gaps.
fn placeholder_layout(window: &mut Window, cx: &mut App) -> gpui::LayoutId {
    window.request_layout(
        Style {
            position: Position::Absolute,
            ..Style::default()
        },
        [],
        cx,
    )
}

/// Cached Markdown entity state for a [`Popover`] so unchanged frames avoid
/// re-parsing, while clamped cards re-measure cleanly if the viewport widens.
struct PopoverMarkdownCache {
    text: SharedString,
    text_view: Entity<TextViewState>,
    last_max_width: Pixels,
    last_rem_size: Pixels,
    clamped: bool,
}

pub(crate) struct PopoverLayoutState {
    bounds: Bounds<Pixels>,
    element: Option<AnyElement>,
}

impl Element for Popover {
    type RequestLayoutState = PopoverLayoutState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let trigger_bounds = match self.trigger_bounds(cx) {
            Some(bounds) => bounds,
            None => {
                return (
                    placeholder_layout(window, cx),
                    PopoverLayoutState {
                        bounds: Bounds::default(),
                        element: None,
                    },
                );
            }
        };

        // Resolve both constraints against the window before measuring Markdown.
        // Fit short content to its text up to a readable maximum width so prose
        // wraps, while the single scroll owner bounds long signatures and
        // documentation without shrinking their rows.
        let rem_size = window.rem_size();
        let inset = rem_size * 0.5;
        let viewport = window.bounds().size;
        let max_width = (rem_size * 32.)
            .min((viewport.width - inset * 2).max(px(0.)))
            .floor();
        let top_space = (trigger_bounds.top() - inset).max(px(0.));
        let bottom_space = (viewport.height - trigger_bounds.bottom() - inset).max(px(0.));
        let max_height = (rem_size * 20.).min(top_space.max(bottom_space));
        let inner_max_height = (max_height - px(2.)).max(px(0.));

        let markdown = self.markdown.clone();
        let (cache, text_view, pin_max_width) =
            window.with_optional_element_state(global_id, |state, _| {
                let cache = state.flatten().unwrap_or_else(|| {
                    let text_view = cx.new(|cx| TextViewState::markdown(markdown.as_str(), cx));
                    Rc::new(RefCell::new(PopoverMarkdownCache {
                        text: markdown.clone(),
                        text_view,
                        last_max_width: max_width,
                        last_rem_size: rem_size,
                        clamped: false,
                    }))
                });
                let (text_view, pin_max_width) = {
                    let mut entry = cache.borrow_mut();
                    let needs_reset = entry.text != markdown
                        || (entry.clamped
                            && (max_width > entry.last_max_width
                                || rem_size != entry.last_rem_size));
                    if needs_reset {
                        entry.text = markdown.clone();
                        entry.text_view =
                            cx.new(|cx| TextViewState::markdown(markdown.as_str(), cx));
                        entry.clamped = false;
                    }
                    let pin_max_width = entry.clamped && max_width <= entry.last_max_width;
                    entry.last_max_width = max_width;
                    entry.last_rem_size = rem_size;
                    (entry.text_view.clone(), pin_max_width)
                };
                ((cache.clone(), text_view, pin_max_width), Some(cache))
            });

        let mut popover = deferred(
            div()
                .id("hover-popover-content")
                .test_support()
                .flex_none()
                .occlude()
                .overflow_hidden()
                .font_family(cx.theme().font_family.clone())
                .text_xs()
                .font_weight(FontWeight::NORMAL)
                .popover_style(cx)
                .shadow_md()
                .rounded(px(4.))
                .border_1()
                .border_color(cx.theme().popover_foreground.opacity(0.5))
                .when(pin_max_width, |this| this.w(max_width))
                .max_w(max_width)
                .max_h(max_height)
                .refine_style(&self.style)
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .max_h(inner_max_height)
                        .child(
                            div()
                                .id("hover-popover-body")
                                .test_support()
                                .px_2()
                                .py_1()
                                .child(render_markdown_state(&text_view, cx)),
                        )
                        .overflow_y_scrollbar(),
                ),
        )
        .with_priority(gpui_base::POPUP_PRIORITY)
        .into_any_element();

        let popover_size = popover.layout_as_root(
            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
            window,
            cx,
        );
        let snap_slack = px(1. / window.scale_factor().max(1.));
        cache.borrow_mut().clamped = popover_size.width + snap_slack >= max_width;
        let y = if popover_size.height <= top_space {
            trigger_bounds.top() - popover_size.height
        } else {
            trigger_bounds.bottom()
        };
        let max_x = (viewport.width - inset - popover_size.width).max(px(0.));
        let min_x = inset.min(max_x);
        let max_y = (viewport.height - inset - popover_size.height).max(px(0.));
        let min_y = inset.min(max_y);
        let pos = point(
            trigger_bounds.left().clamp(min_x, max_x),
            y.clamp(min_y, max_y),
        );

        let layout_id = placeholder_layout(window, cx);
        (
            layout_id,
            PopoverLayoutState {
                bounds: Bounds {
                    origin: pos,
                    size: popover_size,
                },
                element: Some(popover),
            },
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let bounds = request_layout.bounds;
        let Some(popover) = request_layout.element.as_mut() else {
            return;
        };

        window.with_absolute_element_offset(bounds.origin, |window| {
            popover.prepaint(window, cx);
        })
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bounds = request_layout.bounds;
        let Some(popover) = request_layout.element.as_mut() else {
            return;
        };

        popover.paint(window, cx);

        let editor = self.editor.clone();
        // Mouse down out to hide.
        window.on_mouse_event(move |event: &MouseDownEvent, _, _, cx| {
            if !bounds.contains(&event.position) {
                let _ = editor.update(cx, |editor, cx| {
                    editor.clear_hover_state(cx);
                });
            }
        });

        // Mouse out of trigger + popover bounds
        let editor = self.editor.clone();
        let trigger_bounds = self.trigger_bounds(cx).unwrap_or(bounds);
        let keep_open_region = trigger_bounds.union(&bounds);
        window.on_mouse_event(move |event: &MouseMoveEvent, _, _, cx| {
            if !keep_open_region.contains(&event.position) {
                let _ = editor.update(cx, |editor, cx| {
                    editor.clear_hover_state(cx);
                });
            }
        })
    }
}
