use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui_kit::base::animation::ease_out_cubic;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size,
    button::{Button, ButtonRounded, ButtonVariants as _},
    input::EditorState,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, BoxShadow, Context, ElementId,
    Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div, hsla, px,
    rems,
};

use crate::prepared_document::{self, ReadyDocument};
use crate::search_panel::{EditorSearchPanel, ReplaceAllRequest};
use crate::tree_sitter_highlighter::ParseSnapshot;

const TOAST_DURATION: Duration = Duration::from_secs(5);
const TOAST_ENTRANCE_DURATION: Duration = Duration::from_millis(160);
const TOAST_ENTRANCE_OFFSET: Pixels = px(8.);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DocumentActionKind {
    Indent,
    Convert,
    Repair,
    ReplaceAll,
}

impl DocumentActionKind {
    fn wire_name(self) -> &'static str {
        match self {
            Self::Indent => "indent",
            Self::Convert => "convert",
            Self::Repair => "repair",
            Self::ReplaceAll => "replace-all",
        }
    }
}

pub(super) struct ConvertAction {
    editor: Entity<EditorState>,
    syntax: Rc<RefCell<ParseSnapshot>>,
    active_action: Option<DocumentActionKind>,
    selection_reversed: bool,
    error: Option<SharedString>,
    error_revision: u64,
    _dismiss_task: Option<Task<()>>,
}

impl ConvertAction {
    pub(super) fn new(
        editor: &Entity<EditorState>,
        syntax: Rc<RefCell<ParseSnapshot>>,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|_| Self {
            editor: editor.clone(),
            syntax,
            active_action: None,
            selection_reversed: false,
            error: None,
            error_revision: 0,
            _dismiss_task: None,
        })
    }

    pub(super) fn is_busy(&self) -> bool {
        self.active_action.is_some()
    }

    pub(super) fn reset_busy(&mut self, cx: &mut Context<Self>) {
        if self.active_action.take().is_some() {
            self.editor
                .update(cx, |editor, cx| editor.set_temporarily_readonly(false, cx));
            cx.notify();
        }
    }

    pub(super) fn dismiss_error(&mut self, cx: &mut Context<Self>) -> bool {
        self._dismiss_task = None;
        if self.error.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    fn show_error(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.error = Some(message);
        self.error_revision = self.error_revision.wrapping_add(1);
        let revision = self.error_revision;
        self._dismiss_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |this, cx| {
                if this.error_revision == revision {
                    this.dismiss_error(cx);
                }
            });
        }));
    }

    fn begin_action(
        &mut self,
        kind: DocumentActionKind,
        replace: Option<ReplaceAllRequest>,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() || !self.editor.read(cx).is_editable() {
            return;
        }
        let (bytes, selection, reversed) = {
            let state = self.editor.read(cx);
            let text = state.text();
            let mut bytes = Vec::with_capacity(text.len());
            for chunk in text.chunks() {
                bytes.extend_from_slice(chunk.as_bytes());
            }
            (bytes, state.selected_range(), state.is_selection_reversed())
        };
        let revision = self.syntax.borrow().revision;
        self.active_action = Some(kind);
        self.selection_reversed = reversed;
        self.error = None;
        self._dismiss_task = None;
        self.editor
            .update(cx, |editor, cx| editor.set_temporarily_readonly(true, cx));
        let (query, replacement, case_insensitive, regex_mode, preserve_case) = match replace {
            Some(req) => (
                req.query,
                req.replacement,
                req.case_insensitive,
                req.regex_mode,
                req.preserve_case,
            ),
            None => (String::new(), String::new(), false, false, false),
        };
        crate::request_document_action(
            kind.wire_name(),
            revision,
            &bytes,
            selection.start,
            selection.end,
            &query,
            &replacement,
            case_insensitive,
            regex_mode,
            preserve_case,
        );
        cx.notify();
    }

    pub(super) fn convert(&mut self, cx: &mut Context<Self>) {
        self.begin_action(DocumentActionKind::Convert, None, cx);
    }

    pub(super) fn indent(&mut self, cx: &mut Context<Self>) {
        self.begin_action(DocumentActionKind::Indent, None, cx);
    }

    pub(super) fn repair(&mut self, cx: &mut Context<Self>) {
        self.begin_action(DocumentActionKind::Repair, None, cx);
    }

    pub(super) fn replace_all(&mut self, request: ReplaceAllRequest, cx: &mut Context<Self>) {
        self.begin_action(DocumentActionKind::ReplaceAll, Some(request), cx);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_action(
        &mut self,
        revision: u32,
        changed: bool,
        cancelled: bool,
        prepared_id: u32,
        has_selection: bool,
        selection_start: usize,
        selection_end: usize,
        error: String,
        search_panel: &Entity<EditorSearchPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = self.active_action.take() else {
            if prepared_id != 0 {
                prepared_document::cancel_json5_file_preparation(prepared_id);
            }
            return;
        };
        self.editor
            .update(cx, |editor, cx| editor.set_temporarily_readonly(false, cx));
        let next_error = if cancelled {
            if prepared_id != 0 {
                prepared_document::cancel_json5_file_preparation(prepared_id);
            }
            None
        } else if !error.is_empty() {
            if prepared_id != 0 {
                prepared_document::cancel_json5_file_preparation(prepared_id);
            }
            Some(error.into())
        } else if self.syntax.borrow().revision != revision {
            if prepared_id != 0 {
                prepared_document::cancel_json5_file_preparation(prepared_id);
            }
            Some(
                match action {
                    DocumentActionKind::Convert => "Document changed during conversion. Try again.",
                    DocumentActionKind::Indent => "Document changed during indentation. Try again.",
                    DocumentActionKind::Repair => "Document changed during repair. Try again.",
                    DocumentActionKind::ReplaceAll => {
                        "Document changed during replace all. Try again."
                    }
                }
                .into(),
            )
        } else if changed {
            match prepared_document::take_ready_by_id(prepared_id) {
                Ok(ReadyDocument::Prepared(preparation)) => {
                    let selection = has_selection
                        .then_some((selection_start..selection_end, self.selection_reversed));
                    let applied = self.editor.update(cx, |editor, cx| {
                        crate::cursor_preservation::apply_prepared_replacement(
                            editor,
                            preparation,
                            selection,
                            window,
                            cx,
                        )
                    });
                    if applied {
                        None
                    } else {
                        Some("Could not apply document update.".into())
                    }
                }
                _ => Some("Could not apply document update.".into()),
            }
        } else {
            None
        };
        if action == DocumentActionKind::ReplaceAll {
            search_panel.update(cx, |search, cx| {
                if next_error.is_none() && !cancelled && changed {
                    search.reveal_current_match(cx);
                }
                search.focus_replacement(window, cx);
            });
        } else {
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
        if let Some(message) = next_error {
            self.show_error(message, cx);
        } else {
            self.error = None;
            self._dismiss_task = None;
        }
        cx.notify();
    }

    pub(super) fn finish(
        &mut self,
        revision: u32,
        content: String,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_action.take().is_none() {
            return;
        }
        self.editor
            .update(cx, |editor, cx| editor.set_temporarily_readonly(false, cx));
        let next_error = if !error.is_empty() {
            Some(error.into())
        } else if self.syntax.borrow().revision != revision {
            Some("Document changed during conversion. Try again.".into())
        } else {
            self.editor.update(cx, |editor, cx| {
                crate::cursor_preservation::apply_converted_json(editor, content, window, cx);
                editor.focus(window, cx);
            });
            None
        };
        if let Some(message) = next_error {
            self.show_error(message, cx);
        } else {
            self.error = None;
            self._dismiss_task = None;
        }
        cx.notify();
    }

    pub(super) fn toast(entity: &Entity<Self>, cx: &App) -> Option<AnyElement> {
        let state = entity.read(cx);
        let error = state.error.clone()?;
        let revision = state.error_revision;
        let error_accent = crate::palette::get(cx).error_marker;

        let card = div()
            .id(("convert-error-toast", revision))
            .role(Role::Alert)
            .relative()
            .flex()
            .items_center()
            .gap_3()
            .min_w_0()
            .max_w(px(360.))
            .max_h_full()
            .overflow_hidden()
            .pl_4()
            .pr_2()
            .py_2p5()
            .bg(cx.theme().popover)
            .font_family(cx.theme().font_family.clone())
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(error_accent.opacity(0.65))
            .rounded(cx.theme().radius)
            .shadow(toast_shadow(1.))
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .size_2()
                    .rounded_full()
                    .flex_shrink_0()
                    .bg(error_accent),
            )
            .child(div().min_w_0().flex_shrink(1.).text_xs().child(error))
            .child(
                Button::new("dismiss-convert-error")
                    .flex_shrink_0()
                    .cursor_pointer()
                    .with_size(Size::XSmall)
                    .custom(crate::toolbar_button_style(cx))
                    .rounded(ButtonRounded::Small)
                    .icon(Icon::default().data(include_bytes!("../../../assets/icons/close.svg")))
                    .accessibility_label("Dismiss error")
                    .tooltip_with(|window, cx| {
                        crate::shortcuts::tooltip("Dismiss", "Escape", window, cx)
                    })
                    .on_click({
                        let action = entity.clone();
                        move |_, _, cx| {
                            action.update(cx, |action, cx| {
                                action.dismiss_error(cx);
                            });
                        }
                    }),
            );

        let card = if cx.reduce_motion() {
            card.into_any_element()
        } else {
            card.with_animation(
                ElementId::NamedInteger("convert-error-toast-enter".into(), revision),
                Animation::new(TOAST_ENTRANCE_DURATION).with_easing(ease_out_cubic),
                move |this, delta| {
                    this.top(-TOAST_ENTRANCE_OFFSET * (1. - delta))
                        .opacity(delta)
                        .shadow(toast_shadow(delta.powi(3)))
                },
            )
            .into_any_element()
        };

        Some(
            div()
                .absolute()
                .top_3()
                .bottom_3()
                .left_3()
                .right_5()
                .flex()
                .items_start()
                .justify_end()
                .child(card)
                .into_any_element(),
        )
    }
}

fn toast_shadow(strength: f32) -> Vec<BoxShadow> {
    let ink = hsla(0., 0., 0., 0.1 * strength.clamp(0., 1.));
    vec![
        BoxShadow::new(px(0.), px(10.), ink)
            .blur_radius(px(7.5))
            .spread_radius(px(-3.)),
        BoxShadow::new(px(0.), px(4.), ink)
            .blur_radius(px(3.))
            .spread_radius(px(-4.)),
    ]
}

impl Render for ConvertAction {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.is_busy();
        let converting = self.active_action == Some(DocumentActionKind::Convert);
        Button::new("convert-document-to-json")
            .cursor_pointer()
            .with_size(Size::Small)
            .custom(crate::toolbar_button_style(cx))
            .rounded(ButtonRounded::Size(px(4.)))
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(rems(0.5625))
                    .font_weight(gpui_kit::FontWeight::NORMAL)
                    .child("JSON"),
            )
            .accessibility_label("Convert to JSON")
            .tooltip_with(move |window, cx| {
                crate::shortcuts::tooltip(
                    if converting {
                        "Converting to JSON…"
                    } else {
                        "Convert to JSON"
                    },
                    crate::shortcuts::CONVERT,
                    window,
                    cx,
                )
            })
            .disabled(busy)
            .on_click(cx.listener(|this, _, _, cx| this.convert(cx)))
    }
}
