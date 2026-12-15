use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, DefiniteLength, Edges, ElementId, Entity, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Rems, RenderOnce, Role,
    SharedString, StyleRefinement, Styled, TextAlign, TouchPhase,
    Window, div, px, relative,
};

use crate::button::{Button, ButtonVariants as _};
use crate::context_menu::ContextMenu;
use crate::input::clear_button;
use crate::list::{ListDelegate, ListState};
use crate::root::WindowState;
use crate::spinner::Spinner;
use crate::touch_selection::{EditMenuItem, TouchSelectionOverlay};
use crate::{ActiveTheme, Colorize, v_flex};
use crate::{IconName, Size};
use crate::{RoleOverride, Selectable, StyledExt, h_flex};
use crate::{Sizable, StyleSized};
use gpui_base::InputBase as BaseInput;
use gpui_base::input::Editor as BaseEditor;
use gpui_base::input::InputContextMenuCapabilities;
use gpui_base::{LayoutDirection, LogicalStyledExt as _, UnfocusedCursorExt as _};
use rust_i18n::t;

use super::state::{TextInputState, sync_focused_input_registry};
use super::{GutterStyle, InputContentType, InputState};
use crate::ThemeStyled as _;

fn accessibility_role(
    is_multi_line: bool,
    content_type: Option<InputContentType>,
    role: RoleOverride,
) -> Option<Role> {
    role.resolve(|| {
        if is_multi_line {
            return Role::MultilineTextInput;
        }

        match content_type {
            None => Role::TextInput,
            Some(InputContentType::TelephoneNumber) => Role::PhoneNumberInput,
            Some(InputContentType::EmailAddress) => Role::EmailInput,
            Some(InputContentType::Url) => Role::UrlInput,
            Some(InputContentType::Password | InputContentType::NewPassword) => Role::PasswordInput,
            Some(InputContentType::DateTime) => Role::DateTimeInput,
            Some(InputContentType::Birthdate) => Role::DateInput,
            Some(
                InputContentType::Name
                | InputContentType::NamePrefix
                | InputContentType::GivenName
                | InputContentType::MiddleName
                | InputContentType::FamilyName
                | InputContentType::NameSuffix
                | InputContentType::Nickname
                | InputContentType::JobTitle
                | InputContentType::OrganizationName
                | InputContentType::Location
                | InputContentType::FullStreetAddress
                | InputContentType::StreetAddressLine1
                | InputContentType::StreetAddressLine2
                | InputContentType::AddressCity
                | InputContentType::AddressState
                | InputContentType::AddressCityAndState
                | InputContentType::Sublocality
                | InputContentType::CountryName
                | InputContentType::PostalCode
                | InputContentType::CreditCardNumber
                | InputContentType::CreditCardName
                | InputContentType::CreditCardGivenName
                | InputContentType::CreditCardMiddleName
                | InputContentType::CreditCardFamilyName
                | InputContentType::CreditCardSecurityCode
                | InputContentType::CreditCardExpiration
                | InputContentType::CreditCardExpirationMonth
                | InputContentType::CreditCardExpirationYear
                | InputContentType::CreditCardType
                | InputContentType::Username
                | InputContentType::OneTimeCode
                | InputContentType::ShipmentTrackingNumber
                | InputContentType::FlightNumber
                | InputContentType::BirthdateDay
                | InputContentType::BirthdateMonth
                | InputContentType::BirthdateYear
                | InputContentType::CellularEid
                | InputContentType::CellularImei,
            ) => Role::TextInput,
        }
    })
}

fn exposes_accessibility_value(masked: bool, content_type: Option<InputContentType>) -> bool {
    !masked
        && !matches!(
            content_type,
            Some(InputContentType::Password | InputContentType::NewPassword)
        )
}

/// Append the input's built-in context menu items to `menu` and return it.
///
/// A custom context menu, which starts from an empty menu, uses this to keep
/// the default items after its own; read `capabilities` from the state with
/// `context_menu_capabilities()`.
pub fn default_context_menu(
    menu: ContextMenu,
    capabilities: InputContextMenuCapabilities,
) -> ContextMenu {
    let enabled = !capabilities.is_disabled();
    // A read-only input can still navigate the code, it only
    // rejects the items that would change the text.
    let editable = enabled && !capabilities.is_readonly();
    menu.menu_with_disabled(
        t!("Input.Cut"),
        !(editable && capabilities.is_copyable()),
        Box::new(gpui_base::input::Cut),
    )
    .menu_with_disabled(
        t!("Input.Copy"),
        !capabilities.is_copyable(),
        Box::new(gpui_base::input::Copy),
    )
    // Offered whenever the text can change, without peeking
    // at the clipboard: the synchronous read is always empty
    // on the web, and an empty clipboard pastes nothing.
    .menu_with_disabled(
        t!("Input.Paste"),
        !editable,
        Box::new(gpui_base::input::Paste),
    )
    .separator()
    .menu(
        t!("Input.Select All"),
        Box::new(gpui_base::input::SelectAll),
    )
}

/// Append what can be done about `misspelling` to `menu` and return it: each
/// of the spell checker's guesses, which replaces the word, then Learn
/// Spelling. With no misspelling, `menu` is returned as it was.
///
/// The built-in context menu begins with these; a custom one reads the word
/// it was opened on with `context_menu_misspelling()`.
pub fn spelling_context_menu(
    mut menu: ContextMenu,
    misspelling: Option<&gpui_base::input::Misspelling>,
) -> ContextMenu {
    let Some(misspelling) = misspelling else {
        return menu;
    };
    if misspelling.guesses.is_empty() {
        menu = menu.menu_with_disabled(
            t!("Input.No Guesses Found"),
            true,
            Box::new(gpui_base::input::LearnSpelling),
        );
    }
    for guess in &misspelling.guesses {
        menu = menu.menu(
            guess.clone(),
            Box::new(gpui_base::input::CorrectSpelling {
                replacement: guess.clone(),
            }),
        );
    }
    menu.separator()
        .menu(
            t!("Input.Learn Spelling"),
            Box::new(gpui_base::input::LearnSpelling),
        )
        .separator()
}

pub(crate) fn input_style(disabled: bool, cx: &App) -> (Hsla, Hsla) {
    if disabled {
        (
            cx.theme().input.mix_oklab(cx.theme().transparent, 0.8),
            cx.theme().muted_foreground,
        )
    } else {
        (cx.theme().input_background(), cx.theme().foreground)
    }
}

#[derive(IntoElement)]
pub struct Input {
    token_renderer: Option<gpui_base::input::InlineTokenRenderer>,
    token_click_listener: Option<gpui_base::input::InlineTokenClickListener>,
    token_hover_listener: Option<gpui_base::input::InlineTokenHoverListener>,
    id: Option<ElementId>,
    state: TextInputState,
    gutter_style: GutterStyle,
    style: StyleRefinement,
    size: Size,
    prefix: Option<AnyElement>,
    suffix: Option<AnyElement>,
    height: Option<DefiniteLength>,
    appearance: bool,
    cleanable: bool,
    mask_toggle: bool,
    disabled: bool,
    readonly: bool,
    bordered: bool,
    focus_bordered: bool,
    tab_index: isize,
    selected: bool,
    content_type: Option<InputContentType>,
    role: RoleOverride,
    accessibility_id: Option<SharedString>,
    aria_label: Option<SharedString>,

    context_menu_builder: Option<Rc<dyn Fn(ContextMenu, &mut Window, &mut App) -> ContextMenu>>,

    paste_handler: Option<Rc<dyn Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool>>,
    highlight_style_resolver: Option<gpui_base::input::SharedHighlightStyleResolver>,
    list: Option<Rc<dyn super::list_popup::InputList>>,
}

impl Sizable for Input {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Selectable for Input {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl crate::FocusableExt for Input {
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_bordered = enabled;
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.focus_bordered
    }
}

impl Input {
    /// Override syntax and semantic text presentation for this input.
    pub fn highlight_style_resolver(
        mut self,
        resolver: gpui_base::input::SharedHighlightStyleResolver,
    ) -> Self {
        self.highlight_style_resolver = Some(resolver);
        self
    }

    pub fn token<R: IntoElement>(
        mut self,
        render: impl Fn(&super::InlineTokenContext, &mut Window, &mut App) -> R + 'static,
    ) -> Self {
        self.token_renderer = Some(Rc::new(move |token, window, cx| {
            render(token, window, cx).into_any_element()
        }));
        self
    }

    pub fn on_token_click(
        mut self,
        listener: impl Fn(&super::InlineTokenClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.token_click_listener = Some(Rc::new(listener));
        self
    }

    pub fn on_token_hover(
        mut self,
        listener: impl Fn(&super::InlineTokenHoverEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.token_hover_listener = Some(Rc::new(listener));
        self
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn new(state: &Entity<InputState>) -> Self {
        Self::with_state(state.clone().into())
    }

    pub(crate) fn from_state(state: impl Into<TextInputState>) -> Self {
        Self::with_state(state.into())
    }

    fn with_state(state: TextInputState) -> Self {
        Self {
            gutter_style: GutterStyle::default(),
            id: None,
            state,
            size: Size::default(),
            style: StyleRefinement::default(),
            prefix: None,
            suffix: None,
            height: None,
            appearance: true,
            cleanable: false,
            mask_toggle: false,
            disabled: false,
            readonly: false,
            bordered: true,
            focus_bordered: true,
            tab_index: 0,
            selected: false,
            content_type: None,
            role: RoleOverride::default(),
            accessibility_id: None,
            aria_label: None,
            context_menu_builder: None,
            paste_handler: None,
            highlight_style_resolver: None,
            token_renderer: None,
            token_click_listener: None,
            token_hover_listener: None,
            list: None,
        }
    }

    pub(crate) fn gutter_style(mut self, style: GutterStyle) -> Self {
        self.gutter_style = style;
        self
    }

    pub(crate) fn state(&self) -> &TextInputState {
        &self.state
    }

    pub(crate) fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Offer a [`List`](crate::list::List) under the field while the user
    /// types, as an HTML `<input list>` does.
    pub fn list<D: ListDelegate>(mut self, list: &Entity<ListState<D>>) -> Self {
        self.list = Some(Rc::new(list.clone()));
        self
    }

    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.prefix = Some(prefix.into_any_element());
        self
    }

    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.suffix = Some(suffix.into_any_element());
        self
    }

    pub fn h_full(mut self) -> Self {
        self.height = Some(relative(1.));
        self
    }

    pub fn h(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.height = Some(height.into());
        self
    }

    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }

    pub fn focus_bordered(mut self, bordered: bool) -> Self {
        self.focus_bordered = bordered;
        self
    }

    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.cleanable = cleanable;
        self
    }

    pub fn mask_toggle(mut self) -> Self {
        self.mask_toggle = true;
        self
    }

    pub fn content_type(mut self, content_type: InputContentType) -> Self {
        self.content_type = Some(content_type);
        self
    }

    pub fn role(mut self, role: impl Into<RoleOverride>) -> Self {
        self.role = role.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn readonly(mut self, readonly: bool) -> Self {
        self.readonly = readonly;
        self
    }

    pub fn tab_index(mut self, index: isize) -> Self {
        self.tab_index = index;
        self
    }

    /// Sets a custom context menu builder for the input.
    ///
    /// If set, this overrides the built-in right-click context menu; its items
    /// can still be added with [`default_context_menu`]. It shows only while the
    /// state's context menu is enabled, which is the default.
    pub fn context_menu(
        mut self,
        f: impl Fn(ContextMenu, &mut Window, &mut App) -> ContextMenu + 'static,
    ) -> Self {
        self.context_menu_builder = Some(Rc::new(f));
        self
    }

    pub fn on_paste(
        mut self,
        handler: impl Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.paste_handler = Some(Rc::new(handler));
        self
    }

    fn render_touch_selection(
        state: &TextInputState,
        window: &Window,
        cx: &App,
    ) -> Vec<AnyElement> {
        if state.touch_selection(cx).is_none() {
            return Vec::new();
        }
        let capabilities = state.context_menu_capabilities(cx);
        let editable = capabilities.is_editable();
        let copyable = capabilities.is_copyable();
        // Offered whenever the text can change, without peeking at the
        // clipboard: on iOS every read of it shows the system's paste banner,
        // and an empty clipboard pastes nothing.
        let pasteable = editable;
        let selectable = state.text(cx).len() > 0 && !state.is_all_selected(cx);
        let focus_handle = state.presentation(cx).focus_handle().clone();

        let dispatch = {
            let focus_handle = focus_handle.clone();
            move |action: &dyn gpui::Action, window: &mut Window, cx: &mut App| {
                focus_handle.dispatch_action(action, window, cx);
            }
        };
        let mut items = Vec::with_capacity(4);
        if editable && copyable {
            let dispatch = dispatch.clone();
            items.push(EditMenuItem::new(t!("Input.Cut"), move |window, cx| {
                dispatch(&gpui_base::input::Cut, window, cx);
            }));
        }
        if copyable {
            let dispatch = dispatch.clone();
            let state = state.clone();
            items.push(EditMenuItem::new(t!("Input.Copy"), move |window, cx| {
                dispatch(&gpui_base::input::Copy, window, cx);
                state.close_edit_menu(cx);
            }));
        }
        if pasteable {
            let dispatch = dispatch.clone();
            items.push(EditMenuItem::new(t!("Input.Paste"), move |window, cx| {
                dispatch(&gpui_base::input::Paste, window, cx);
            }));
        }
        if selectable {
            let state = state.clone();
            items.push(EditMenuItem::new(
                t!("Input.Select All"),
                move |window, cx| state.select_all_from_edit_menu(window, cx),
            ));
        }

        let drag_state = state.clone();
        let source_state = state.clone();
        TouchSelectionOverlay::new(
            ("input-touch-selection", state.entity_id()),
            move |_, cx| source_state.touch_selection(cx),
        )
        .handles(move |edge, phase, position, _, cx| match phase {
            TouchPhase::Started => drag_state.begin_edge_drag(edge, position, cx),
            TouchPhase::Moved => drag_state.update_edge_drag(position, cx),
            TouchPhase::Ended | TouchPhase::Cancelled => drag_state.end_edge_drag(cx),
        })
        .items(items)
        .into_elements(window, cx)
    }

    fn render_toggle_mask_button(state: &TextInputState, cx: &App) -> impl IntoElement {
        let masked = state.presentation(cx).is_masked();
        Button::new("toggle-mask")
            .icon(if masked {
                IconName::Eye
            } else {
                IconName::EyeOff
            })
            .xsmall()
            .text()
            .tab_stop(false)
            .on_click({
                let state = state.clone();
                move |_, window, cx| state.toggle_masked(window, cx)
            })
    }

    fn handle_accessibility_set_value(
        state: &TextInputState,
        data: Option<&gpui::accesskit::ActionData>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(gpui::accesskit::ActionData::Value(value)) = data else {
            return;
        };
        if !state.presentation(cx).is_editable() {
            return;
        }
        state.replace_all(value.to_string(), window, cx);
    }

    fn handle_accessibility_focus(state: &TextInputState, window: &mut Window, cx: &mut App) {
        if !state.presentation(cx).is_disabled() {
            state.focus(window, cx);
        }
    }

    fn render_editor(
        input_state: TextInputState,
        gutter_style: GutterStyle,
        search_panel: Option<AnyElement>,
        disabled: bool,
        _: &Window,
    ) -> impl IntoElement {
        let context_menu_state = input_state.clone();
        v_flex().size_full().children(search_panel).child(
            div()
                .relative()
                .flex_1()
                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    // InputBaseState's `track_focus` sets `default_prevented` while
                    // bubbling `MouseDown` so ancestors do not steal focus; do not
                    // treat that focus guard as cancelling the context-menu press.
                    if !disabled && context_menu_state.is_context_menu_enabled(cx) {
                        WindowState::arm_context_menu(window, cx);
                    }
                })
                .child(match input_state {
                    TextInputState::Editor(state) => BaseEditor::new(&state)
                        .with_line_number_renderer(gutter_style)
                        .into_any_element(),
                    state => state.into_any_element(),
                }),
        )
    }
}

impl Styled for Input {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// The text alignment of the start edge in the global layout direction.
fn start_text_align(cx: &App) -> TextAlign {
    if LayoutDirection::global(cx).is_rtl() {
        TextAlign::Right
    } else {
        TextAlign::Left
    }
}

impl RenderOnce for Input {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const LINE_HEIGHT: Rems = Rems(1.25);
        // Unless the caller aligns the text, it starts on the start edge.
        let text_align = self
            .style
            .text
            .text_align
            .unwrap_or_else(|| start_text_align(cx));
        let state = self.state.clone();
        state.install_token_presentation(
            Some(self.token_renderer.unwrap_or_else(|| {
                Rc::new(|token, _, _| super::InputToken::new(token).into_any_element())
            })),
            self.token_click_listener,
            matches!(
                self.content_type,
                Some(InputContentType::Password | InputContentType::NewPassword)
            ),
            cx,
        );
        state.install_token_hover_presentation(self.token_hover_listener, cx);
        // Which kind of input this registers as follows from the state itself.
        sync_focused_input_registry(&state, window, cx);

        state.ensure_highlighter_factory(crate::highlighter::input_highlighter_factory(), cx);
        let editor_surface = self
            .style
            .background
            .as_ref()
            .and_then(|fill| fill.color())
            .and_then(|background| background.as_solid())
            .filter(|color| color.a == 1.);
        state.set_editor_style(
            gpui_base::input::InputEditorStyle {
                foreground: cx.theme().foreground,
                muted_foreground: cx
                    .theme()
                    .highlight_theme
                    .style
                    .editor_line_number
                    .unwrap_or(cx.theme().muted_foreground),
                background: editor_surface.unwrap_or_else(|| cx.theme().editor_background()),
                border: cx.theme().border,
                selection: cx.theme().selection,
                caret: cx.theme().caret,
                diagnostics: gpui_base::input::DiagnosticColors {
                    error: cx.theme().highlight_theme.style.status.error(cx),
                    warning: cx.theme().highlight_theme.style.status.warning(cx),
                    info: cx.theme().highlight_theme.style.status.info(cx),
                    hint: cx.theme().highlight_theme.style.status.hint(cx),
                },
                highlight_styles: self
                    .highlight_style_resolver
                    .clone()
                    .unwrap_or_else(|| cx.theme().highlight_theme.clone()),
                editor_invisible: cx.theme().highlight_theme.style.editor_invisible,
                editor_active_line: cx.theme().highlight_theme.style.editor_active_line,
                editor_active_line_number: cx
                    .theme()
                    .highlight_theme
                    .style
                    .editor_active_line_number,
                editor_gutter_background: editor_surface.or(cx
                    .theme()
                    .highlight_theme
                    .style
                    .editor_gutter_background),
                fold_icon_renderer: Some({
                    let color = cx
                        .theme()
                        .highlight_theme
                        .style
                        .editor_line_number
                        .unwrap_or(cx.theme().muted_foreground);
                    Rc::new(move |_, folded| {
                        gpui::svg()
                            .data(if folded {
                                gpui_kit_assets::__private::ChevronRight.1
                            } else {
                                gpui_kit_assets::__private::ChevronDown.1
                            })
                            .size(px(14.))
                            .text_color(color)
                            .into_any_element()
                    })
                }),
            },
            cx,
        );
        let presentation = state.presentation(cx);
        state.set_editor_paddings(
            if presentation.is_multi_line() {
                let gutter_padding = if presentation.is_code_editor() {
                    px(2.)
                } else {
                    self.size.input_px()
                };
                let (left, right) = if presentation.gutter_side().is_left() {
                    (gutter_padding, self.size.input_px())
                } else {
                    (self.size.input_px(), gutter_padding)
                };
                Edges {
                    top: if presentation.is_code_editor() {
                        px(0.)
                    } else {
                        self.size.input_py()
                    },
                    right,
                    bottom: self.size.input_py(),
                    left,
                }
            } else {
                Edges::default()
            },
            cx,
        );
        state.set_disabled(self.disabled, cx);
        state.set_readonly(self.readonly, cx);
        state.set_text_align(text_align, cx);
        let custom = self.context_menu_builder.clone();
        let misspelling = state.context_menu_misspelling();
        state.on_context_menu(
            Rc::new(move |capabilities, position, window, cx| {
                // Ignore stale right-click state left behind when a previous
                // press started inside the input and released outside it.
                if !WindowState::take_input_context_menu_gesture(window, cx) {
                    return;
                }
                let menu = match custom.as_ref() {
                    Some(custom) => custom(ContextMenu::new(), window, cx),
                    None => {
                        let misspelling = misspelling(cx);
                        let menu =
                            spelling_context_menu(ContextMenu::new(), misspelling.as_ref());
                        default_context_menu(menu, capabilities)
                    }
                };
                menu.show(position, window, cx);
            }),
            cx,
        );
        // The engine ignores `Paste` on a read-only or disabled input; the hook
        // must not see a paste the input itself would refuse.
        let paste_handler = self
            .paste_handler
            .clone()
            .filter(|_| state.presentation(cx).is_editable());
        let mut overlays = state.render_overlays(window, cx);
        let search_open = overlays.search.is_some();
        overlays
            .floating
            .extend(Self::render_touch_selection(&state, window, cx));

        let presentation = state.presentation(cx);
        let content_type = self.content_type;
        let disabled = self.disabled;
        // A list belongs to a single-line input, like an HTML `<input list>`.
        let list_popup = match (&state, self.list.take()) {
            (TextInputState::Input(input), Some(list)) => Some(super::list_popup::ListPopup::new(
                input,
                list,
                !self.disabled && !self.readonly,
                self.size,
                window,
                cx,
            )),
            _ => None,
        };
        let is_multi_line = presentation.is_multi_line();
        // Without a content type, a masked input is a password field to screen
        // readers, so they announce it as one.
        // An input with a list is a combo box, which tells whether its popup
        // is open, as an HTML `<input list>` is.
        let list_expanded = list_popup.as_ref().map(|popup| popup.is_visible());
        let accessibility_role = match (list_expanded, self.role) {
            (Some(_), RoleOverride::Implicit) => Some(Role::ComboBox),
            _ => accessibility_role(
                is_multi_line,
                content_type.or(presentation
                    .is_masked()
                    .then_some(InputContentType::Password)),
                self.role,
            ),
        };
        let frame_focus_handle = window
            .use_keyed_state(("input-frame-focus", state.entity_id()), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let focused = !presentation.is_disabled()
            && (state.has_selection_focus(window, cx)
                || frame_focus_handle.contains_focused(window, cx));

        let gap_x = match self.size {
            Size::Small => px(4.),
            Size::Large => px(8.),
            _ => px(6.),
        };

        let (bg, _) = input_style(presentation.is_disabled(), cx);
        let bg = if presentation.is_code_editor() {
            cx.theme().editor_background()
        } else {
            bg
        };
        let bg = if presentation.is_disabled() {
            bg.opacity(0.5)
        } else {
            bg
        };
        let prefix = self.prefix;
        let suffix = self.suffix;
        let show_clear_button = self.cleanable
            && presentation.is_editable()
            && !presentation.is_loading()
            && state.text(cx).len() > 0
            && !presentation.is_multi_line();
        let has_suffix =
            suffix.is_some() || presentation.is_loading() || self.mask_toggle || show_clear_button;

        let placeholder = Some(presentation.placeholder().clone()).filter(|p| !p.is_empty());

        // Don't use a mask-derived placeholder ("(___)___-___") as an aria_label fallback.
        let placeholder_is_mask = presentation.mask_placeholder() == placeholder.as_deref();

        let aria_label = match self.aria_label {
            Some(label) => Some(label),
            None if placeholder_is_mask => None,
            None => placeholder.clone(),
        };
        state.set_accessibility(
            gpui_base::input::InputAccessibility::new(accessibility_role)
                .with_label(aria_label)
                .with_placeholder(placeholder)
                .with_accessibility_id(self.accessibility_id)
                .with_expanded(list_expanded)
                .with_value_exposed(exposes_accessibility_value(
                    presentation.is_masked(),
                    content_type,
                )),
            cx,
        );
        let id = self
            .id
            .unwrap_or_else(|| ("input", state.entity_id()).into());
        BaseInput::new(id)
            // The editor owns text semantics. Delegating `semantic_owner` keeps
            // this frame presentational while scoping addon controls, custom
            // IDs and focus styling without registering the editor's
            // FocusHandle a second time.
            .semantic_owner(state.entity_id())
            .focused(focused)
            .disabled(disabled)
            .track_focus(&frame_focus_handle)
            .when(!presentation.is_disabled(), |this| {
                let state = state.clone();
                this.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    // Forward frame-padding clicks to the inner text state when no
                    // prefix/suffix control already consumed the press, and prevent
                    // BaseInput::track_focus from reclaiming focus onto the outer frame.
                    if !window.default_prevented() {
                        if !state.presentation(cx).focus_handle().is_focused(window) {
                            state.focus(window, cx);
                        }
                        window.prevent_default();
                    }
                })
            })
            .on_mouse_down(MouseButton::Right, {
                let state = state.clone();
                move |event, window, cx| {
                    // The text element has already taken focus. Publish its state
                    // before an outer ContextMenu resolves the selection owner;
                    // render-time registration still names the previous input.
                    sync_focused_input_registry(&state, window, cx);
                    // InputBaseState's `track_focus` sets `default_prevented` on
                    // `MouseDown` as it bubbles; arm whenever the press landed
                    // within the enabled single-line text area.
                    if !disabled && !is_multi_line && state.is_context_menu_enabled(cx) {
                        let bounds = state.input_bounds(cx);
                        if bounds.left() <= event.position.x && event.position.x <= bounds.right() {
                            WindowState::arm_context_menu(window, cx);
                        }
                    }
                }
            })
            .when(disabled, |this| {
                this.capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
            })
            .styles(|styles| {
                styles.focused(|style| {
                    style.when(
                        self.appearance && self.bordered && self.focus_bordered,
                        |style| style.border_1().border_color(cx.theme().ring),
                    )
                })
            })
            .flex_row_dir(cx)
            .size_full()
            .line_height(LINE_HEIGHT)
            .when(!is_multi_line, |this| {
                this.input_px(self.size).input_py(self.size)
            })
            .input_h(self.size)
            .input_text_size(self.size)
            .items_center()
            .when(presentation.is_multi_line(), |this| {
                this.h_auto()
                    .when_some(self.height, |this, height| this.h(height))
            })
            .when(self.appearance, |this| {
                this.bg(bg)
                    .rounded(cx.theme().radius)
                    .when(self.bordered, |this| {
                        this.border_1().border_color(cx.theme().input)
                    })
            })
            .items_center()
            .gap(gap_x)
            // The text element paints in the color it inherits, and a host
            // other than `Root` may hand down none.
            .text_color(cx.theme().foreground)
            .refine_style(&self.style)
            .when(
                focused && self.appearance && self.bordered && self.focus_bordered,
                |this| this.focus_ring_style(window, cx),
            )
            .children(prefix.map(|p| {
                div()
                    .when(presentation.is_disabled(), |this| this.opacity(0.5))
                    .child(p)
            }))
            .when(presentation.is_multi_line(), |this| {
                this.child(Self::render_editor(
                    state.clone(),
                    self.gutter_style,
                    overlays.search,
                    disabled,
                    window,
                ))
            })
            .when(!presentation.is_multi_line(), |this| {
                this.child(state.clone().into_any_element())
            })
            .when(has_suffix, |this| {
                this.pe(self.size.input_px(), cx).child(
                    h_flex()
                        .flex_row_dir(cx)
                        .id("suffix")
                        .gap(gap_x)
                        .items_center()
                        .cursor_default()
                        .when(presentation.is_disabled(), |this| this.opacity(0.5))
                        .when(presentation.is_loading(), |this| {
                            this.child(Spinner::new().color(cx.theme().muted_foreground))
                        })
                        .when(self.mask_toggle, |this| {
                            this.child(Self::render_toggle_mask_button(&state, cx))
                        })
                        .when(show_clear_button, |this| {
                            this.child(clear_button(cx).on_click({
                                let state = state.clone();
                                move |_, window, cx| {
                                    state.clean(window, cx);
                                    state.focus(window, cx);
                                }
                            }))
                        })
                        .children(suffix)
                        .track_unfocused_cursor(),
                )
            })
            .relative()
            .when(!overlays.floating.is_empty(), |this| {
                this.child(div().absolute().inset_0().children(overlays.floating))
            })
            .when_some(list_popup, |this, popup| popup.attach(this, cx))
            .when_some(paste_handler, |this, handler| {
                this.capture_action(move |_: &gpui_base::input::Paste, window, cx| {
                    if let Some(clipboard) = cx.read_from_clipboard() {
                        if handler(&clipboard, window, cx) {
                            cx.stop_propagation();
                        }
                    }
                })
            })
            // The frame holds both the editor and its search panel, so these
            // reach the panel from either one.
            .when(search_open, |this| {
                let replace_all = state.clone();
                this.on_action(move |_: &super::ReplaceNext, window, cx| {
                    if !state.replace_search_next(window, cx) {
                        cx.propagate();
                    }
                })
                .on_action(move |_: &super::ReplaceAll, window, cx| {
                    if !replace_all.replace_search_all(window, cx) {
                        cx.propagate();
                    }
                })
            })
            .render(window, cx)
    }
}
