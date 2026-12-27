//! The Theme dialog: a row of previews of the themes for each mode, which starts
//! with the one in use. A search also finds themes of the Open VSX Registry. The
//! user can import themes from files.

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::input::{HighlightStyleResolver as _, MoveDown};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{
    ActiveTheme as _, Colorize as _, Disableable as _, Icon, Sizable as _, Size,
    VirtualListScrollHandle,
    button::{Button, ButtonVariants as _},
    h_virtual_list,
    highlighter::{HighlightTheme, HighlightThemeStyle, SyntaxColors, ThemeStyle},
    input::{Enter, Input, InputEvent, InputState},
    theme::ThemeMode,
    tooltip::Tooltip,
};
use gpui_kit::{
    App, AppContext as _, BorrowAppContext as _, Context, Entity, FocusHandle, Global,
    HighlightStyle, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    Render, Role, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledText, Subscription, Window, div, prelude::FluentBuilder as _, px, relative, rems, rgb,
    size,
};

use crate::info_dialogs::about_link;
use crate::palette::{self, Palette};
use crate::theme_host::{self, ColorScheme};
use crate::themes::{self, Rgb, Theme};

const CARD_WIDTH: f32 = 10.5;
const CARD_HEIGHT: f32 = 6.5;
const GAP: f32 = 0.75;
/// The padding of the page around the panel, on both sides.
const PAGE_PADDING: f32 = 2.;

/// Ids of the built-in themes, which are the defaults of their mode.
const DARCULA: &str = "darcula";
const JETBRAINS_LIGHT: &str = "jetbrains-light";

/// The themes the user imported, or found and used, the latest first.
#[derive(Default)]
pub(super) struct CustomThemes {
    themes: Vec<Theme>,
    /// Whether the rows must still go to the themes of an import.
    imported: bool,
    /// Why the last import failed.
    error: Option<SharedString>,
}
impl Global for CustomThemes {}

/// The themes of the Open VSX Registry which match a query.
#[derive(Default)]
pub(super) struct FoundThemes {
    query: String,
    /// The themes, with the extensions they are from.
    themes: Vec<(Theme, SharedString)>,
    progress: Progress,
}
impl Global for FoundThemes {}

#[derive(Clone, Copy, Default, PartialEq)]
enum Progress {
    #[default]
    Done,
    Searching,
    /// The next themes start at this offset.
    More(u32),
    Failed,
}

impl FoundThemes {
    fn search(query: &str, cx: &mut App) {
        let found = cx.global::<Self>();
        if found.query == query && found.progress != Progress::Failed {
            return;
        }
        cx.set_global(Self {
            query: query.to_owned(),
            themes: Vec::new(),
            progress: if query.is_empty() {
                Progress::Done
            } else {
                Progress::Searching
            },
        });
        theme_host::request_theme_search(query, 0);
    }

    fn search_more(cx: &mut App) {
        let found = cx.global::<Self>();
        if let Progress::More(offset) = found.progress {
            theme_host::request_theme_search(&found.query, offset);
            cx.global_mut::<Self>().progress = Progress::Searching;
        }
    }

    fn find(&self, id: &str) -> Option<&Theme> {
        let mut themes = self.themes.iter().map(|(theme, _)| theme);
        themes.find(|theme| theme.id == id)
    }
}

/// Adds the themes of an extension to the results of a search.
pub(super) fn add_found(query: &str, extension: &str, themes: Vec<Theme>, cx: &mut App) {
    if cx.global::<FoundThemes>().query != query {
        return;
    }
    let found = &mut cx.global_mut::<FoundThemes>().themes;
    for mut theme in themes {
        // Many extensions have a theme of the same name.
        theme.id = themes::custom_id(&format!("{extension}/{}", theme.name), theme.dark);
        // Some are only copies of others.
        let copy = |other: &Theme| other.name == theme.name && other.source == theme.source;
        let known = themes::all().iter().any(copy)
            || found
                .iter()
                .any(|(other, _)| other.id == theme.id || copy(other));
        if !known {
            found.push((theme, extension.to_owned().into()));
        }
    }
}

pub(super) fn finish_search(query: &str, next: u32, failed: bool, cx: &mut App) {
    if cx.global::<FoundThemes>().query == query {
        cx.global_mut::<FoundThemes>().progress = match next {
            _ if failed => Progress::Failed,
            0 => Progress::Done,
            next => Progress::More(next),
        };
    }
}

impl CustomThemes {
    pub(super) fn load(json: &str) -> Self {
        Self {
            themes: themes::parse_custom(json),
            ..Self::default()
        }
    }

    fn store(&self) {
        theme_host::store_custom_themes(&if self.themes.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&self.themes).unwrap_or_default()
        });
    }
}

/// Applies the custom themes which another page saved.
pub(super) fn reload(json: &str, cx: &mut App) {
    let themes = themes::parse_custom(json);
    if cx.global::<CustomThemes>().themes != themes {
        cx.global_mut::<CustomThemes>().themes = themes;
        refresh(cx);
    }
}

/// Adds the themes of a file and chooses its first one for each mode. An
/// import of several files only clears the previous errors with the first.
pub(super) fn import(file_name: &str, bytes: &[u8], first: bool, cx: &mut App) {
    let result = crate::theme_import::import(file_name, bytes);
    let chosen = cx.update_global::<CustomThemes, _>(|custom, _| {
        if first {
            custom.error = None;
        }
        match result {
            Ok(mut imported) => {
                let chosen = [true, false].map(|dark| {
                    let theme = imported.iter().find(|theme| theme.dark == dark)?;
                    Some((dark, theme.id.to_string()))
                });
                custom
                    .themes
                    .retain(|theme| imported.iter().all(|new| new.id != theme.id));
                imported.append(&mut custom.themes);
                custom.themes = imported;
                custom.imported = true;
                custom.store();
                chosen
            }
            Err(error) => {
                let previous = custom.error.take();
                let previous = previous.map_or(String::new(), |error| format!("{error}\n"));
                custom.error = Some(format!("{previous}{file_name}: {error}").into());
                [None, None]
            }
        }
    });
    for (dark, id) in chosen.into_iter().flatten() {
        select(&id, dark, cx);
    }
    refresh(cx);
}

/// Saves a found theme, so it can be used without the registry.
fn keep(id: &str, cx: &mut App) {
    let custom = &cx.global::<CustomThemes>().themes;
    if custom.iter().any(|theme| theme.id == id) {
        return;
    }
    if let Some(theme) = cx.global::<FoundThemes>().find(id).cloned() {
        let custom = cx.global_mut::<CustomThemes>();
        custom.themes.insert(0, theme);
        custom.store();
    }
}

fn remove(id: &str, cx: &mut App) {
    cx.update_global::<CustomThemes, _>(|custom, _| {
        custom.themes.retain(|theme| theme.id != id);
        custom.store();
    });
    for dark in [false, true] {
        if cx.global::<ColorScheme>().theme(dark) == id {
            select(default_id(dark), dark, cx);
        }
    }
    refresh(cx);
}

/// The colors of the current theme can change without another one being chosen.
fn refresh(cx: &mut App) {
    let scheme = cx.global::<ColorScheme>();
    if themes::is_custom(scheme.theme(scheme.dark)) {
        crate::set_theme(cx);
    }
    cx.refresh_windows();
}

fn default_id(dark: bool) -> &'static str {
    if dark { DARCULA } else { JETBRAINS_LIGHT }
}

/// Remembers a theme for a mode, with an empty id for the default one. The
/// page reports the change back.
fn select(id: &str, dark: bool, cx: &App) {
    let palette = palette(id, dark, cx);
    let id = if id == default_id(dark) { "" } else { id };
    theme_host::request_select_theme(
        dark,
        id,
        &palette.background.to_hex(),
        &palette.foreground.to_hex(),
    );
}

/// Width of the panel and its padding, in rems. Without the usual padding, two
/// cards still fit side by side on a phone.
pub(super) fn panel_size(window: &Window) -> (f32, f32) {
    let width = (window.viewport_size().width / window.rem_size() - PAGE_PADDING).min(54.);
    let padding = 3.;
    let two_cards = 2. * CARD_WIDTH + GAP;
    if width - 2. * padding < two_cards {
        (width, 1.)
    } else {
        (width, padding)
    }
}

fn find<'a>(id: &str, cx: &'a App) -> Option<&'a Theme> {
    let mut custom = cx.global::<CustomThemes>().themes.iter();
    custom
        .find(|theme| theme.id == id)
        .or_else(|| themes::find(id))
        .or_else(|| cx.global::<FoundThemes>().find(id))
}

/// The colors of a theme, or the default ones of the mode when it is unknown.
pub(super) fn palette(id: &str, dark: bool, cx: &App) -> Palette {
    match id {
        DARCULA => return palette::built_in(true),
        JETBRAINS_LIGHT => return palette::built_in(false),
        _ => {}
    }
    let Some(theme) = find(id, cx) else {
        return palette::built_in(dark);
    };
    let colors = theme.colors();
    let color = |color: Rgb| Hsla::from(rgb(color));
    let style = |color: Rgb| {
        Some(ThemeStyle {
            color: Some(rgb(color).into()),
            font_style: None,
            font_weight: None,
        })
    };
    Palette {
        background: color(colors.background),
        foreground: color(colors.foreground),
        toolbar: color(colors.toolbar),
        popover: color(colors.popover),
        ui_foreground: color(colors.foreground),
        icon: color(colors.icon),
        hover: color(colors.hover),
        active: color(colors.active),
        border: color(colors.border),
        separator: color(colors.separator),
        status_border: Some(color(colors.separator)),
        scrollbar: Some(color(colors.scrollbar)),
        selection: color(colors.selection),
        caret: color(colors.caret),
        link: color(colors.link),
        accent: Some(color(colors.accent)),
        error: Some(color(colors.error)),
        error_marker: color(colors.error),
        search: color(colors.search),
        bracket_foreground: color(colors.bracket_foreground),
        bracket_background: color(colors.bracket_background),
        fold_foreground: color(colors.foreground),
        fold_background: color(colors.fold_background),
        syntax: HighlightTheme {
            name: theme.name.to_string(),
            appearance: if theme.dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            style: HighlightThemeStyle {
                editor_background: Some(color(colors.background)),
                editor_foreground: Some(color(colors.foreground)),
                editor_gutter_background: Some(color(colors.background)),
                editor_line_number: Some(color(colors.line_number)),
                editor_active_line: Some(color(colors.active_line)),
                editor_active_line_number: Some(color(colors.line_number)),
                editor_invisible: Some(color(colors.invisible)),
                syntax: SyntaxColors {
                    comment: style(colors.comment),
                    comment_doc: style(colors.comment),
                    string: style(colors.string),
                    string_escape: style(colors.string_escape),
                    boolean: style(colors.constant),
                    constant: style(colors.constant),
                    number: style(colors.number),
                    property: style(colors.property),
                    punctuation: style(colors.delimiter),
                    punctuation_bracket: style(colors.bracket),
                    punctuation_delimiter: style(colors.delimiter),
                    operator: style(colors.delimiter),
                    ..Default::default()
                },
                ..Default::default()
            },
        },
    }
}

#[derive(Clone)]
struct Choice {
    id: SharedString,
    name: SharedString,
    dark: bool,
    /// Where the theme was found, unless it is saved.
    extension: Option<SharedString>,
}

impl Choice {
    fn new(theme: &Theme) -> Self {
        Self {
            id: theme.id.clone().into(),
            name: theme.name.clone().into(),
            dark: theme.dark,
            extension: None,
        }
    }

    fn built_in(dark: bool) -> Self {
        Self {
            id: default_id(dark).into(),
            name: if dark { "Darcula" } else { "JetBrains Light" }.into(),
            dark,
            extension: None,
        }
    }

    /// The theme in use for a mode.
    fn in_use(dark: bool, cx: &App) -> Self {
        match cx.global::<ColorScheme>().theme(dark) {
            DARCULA => Self::built_in(true),
            JETBRAINS_LIGHT => Self::built_in(false),
            id => find(id, cx).map_or_else(|| Self::built_in(dark), Self::new),
        }
    }

    fn is_saved(&self) -> bool {
        themes::is_custom(&self.id) && self.extension.is_none()
    }

    fn matches(&self, words: &[&str]) -> bool {
        let name = self.name.to_lowercase();
        let kind = if self.dark { "dark" } else { "light" };
        let custom = if themes::is_custom(&self.id) {
            "custom"
        } else {
            ""
        };
        // The id has the name without accents.
        words.iter().all(|word| {
            [&name, &*self.id, kind, custom]
                .iter()
                .any(|text| text.contains(word))
        })
    }
}

/// The themes for one mode.
struct Row {
    dark: bool,
    /// The theme in use, and then the others: the saved ones, those which come
    /// with the editor and the found ones.
    choices: Vec<Choice>,
    scroll: VirtualListScrollHandle,
    focus: FocusHandle,
    /// The theme which the keyboard has reached.
    cursor: SharedString,
}

impl Row {
    fn new(dark: bool, cx: &App) -> Self {
        Self {
            dark,
            choices: Vec::new(),
            scroll: VirtualListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            cursor: SharedString::default(),
        }
    }

    fn cursor_index(&self) -> usize {
        let mut choices = self.choices.iter();
        choices
            .position(|choice| choice.id == self.cursor)
            .unwrap_or(usize::from(self.choices.len() > 1))
    }

    fn scroll_to_start(&self) {
        self.scroll.scroll_to_item(0, ScrollStrategy::Nearest);
    }
}

pub(super) struct ThemePicker {
    search: Entity<InputState>,
    /// For light and dark mode.
    rows: [Row; 2],
    /// Whether the themes in use stay in place when their row scrolls.
    pinned: bool,
    /// How many themes fit in the scrolling part of a row.
    visible: usize,
    registry_focus: FocusHandle,
    _subscriptions: [Subscription; 4],
}

impl ThemePicker {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.global_mut::<CustomThemes>().error = None;
        FoundThemes::search("", cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search for more themes"));
        let subscriptions = [
            cx.subscribe(&search, |this, search, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = search.read(cx).value();
                    FoundThemes::search(query.trim(), cx);
                    this.update_choices(cx);
                    for row in &mut this.rows {
                        row.cursor = SharedString::default();
                        row.scroll_to_start();
                    }
                }
            }),
            cx.observe_global::<CustomThemes>(|this, cx| {
                this.update_choices(cx);
                if cx.global::<CustomThemes>().imported {
                    cx.global_mut::<CustomThemes>().imported = false;
                    this.rows.iter().for_each(Row::scroll_to_start);
                }
            }),
            cx.observe_global::<FoundThemes>(Self::update_choices),
            cx.observe_global::<ColorScheme>(Self::update_choices),
        ];
        let mut this = Self {
            search,
            rows: [false, true].map(|dark| Row::new(dark, cx)),
            pinned: true,
            visible: 1,
            registry_focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        };
        this.update_choices(cx);
        this
    }

    fn update_choices(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let custom = &cx.global::<CustomThemes>().themes;
        let known = custom
            .iter()
            .map(Choice::new)
            .chain([false, true].map(Choice::built_in))
            .chain(themes::all().iter().map(Choice::new))
            .filter(|choice| choice.matches(&words));
        // The registry has matched the name or the description already.
        let found = cx.global::<FoundThemes>().themes.iter();
        let found = found.map(|(theme, extension)| Choice {
            extension: Some(extension.clone()),
            ..Choice::new(theme)
        });
        let choices: Vec<Choice> = known.chain(found).collect();
        for row in &mut self.rows {
            let others = choices.iter().filter(|choice| choice.dark == row.dark);
            let mut ids = HashSet::new();
            row.choices = std::iter::once(Choice::in_use(row.dark, cx))
                .chain(others.cloned())
                .filter(|choice| ids.insert(choice.id.clone()))
                .collect();
        }
        cx.notify();
    }

    fn row(&self, dark: bool) -> &Row {
        &self.rows[usize::from(dark)]
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        // The search field would open the on-screen keyboard.
        if window.last_input_was_touch() {
            self.row(false).focus.focus(window, cx);
        } else {
            self.focus_search(window, cx);
        }
    }

    fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    /// Goes from the search field to its results.
    fn enter_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Tries again after a failure.
        let query = self.search.read(cx).value();
        FoundThemes::search(query.trim(), cx);
        if let Some(row) = self.rows.iter().find(|row| row.choices.len() > 1) {
            row.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn move_cursor(&mut self, dark: bool, index: usize, cx: &mut Context<Self>) {
        let pinned = usize::from(self.pinned);
        let row = &mut self.rows[usize::from(dark)];
        let index = index.min(row.choices.len() - 1);
        row.cursor = row.choices[index].id.clone();
        if let Some(index) = index.checked_sub(pinned) {
            row.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// Uses a theme for the mode of its row, which puts it first.
    fn choose(&mut self, dark: bool, index: usize, cx: &mut Context<Self>) {
        let row = &mut self.rows[usize::from(dark)];
        let Some(choice) = row.choices.get(index).filter(|_| index > 0) else {
            return;
        };
        let id = choice.id.clone();
        row.cursor = id.clone();
        if !self.pinned {
            row.scroll_to_start();
        }
        // Before the choice, so other pages know the theme.
        keep(&id, cx);
        select(&id, dark, cx);
        cx.notify();
    }

    fn navigate(
        &mut self,
        dark: bool,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let index = self.row(dark).cursor_index();
        match event.keystroke.key.as_str() {
            "enter" | "space" => self.choose(dark, index, cx),
            "up" if dark => self.row(false).focus.focus(window, cx),
            "up" => self.focus_search(window, cx),
            "down" => self.row(true).focus.focus(window, cx),
            "left" => self.move_cursor(dark, index.saturating_sub(1), cx),
            "right" => self.move_cursor(dark, index + 1, cx),
            "pageup" => self.move_cursor(dark, index.saturating_sub(self.visible), cx),
            "pagedown" => self.move_cursor(dark, index + self.visible, cx),
            "home" => self.move_cursor(dark, 0, cx),
            "end" => self.move_cursor(dark, usize::MAX, cx),
            "delete" => self.remove(dark, index, cx),
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn remove(&mut self, dark: bool, index: usize, cx: &mut Context<Self>) {
        let choice = self.row(dark).choices.get(index);
        if let Some(id) = choice
            .filter(|choice| choice.is_saved())
            .map(|choice| choice.id.clone())
        {
            // Its neighbor takes its place.
            self.move_cursor(dark, index + 1, cx);
            remove(&id, cx);
        }
    }

    fn card(
        &self,
        dark: bool,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let row = self.row(dark);
        let choice = row.choices.get(index)?;
        let in_use = index == 0;
        let palette = palette(&choice.id, choice.dark, cx);
        let focused = index == row.cursor_index()
            && row.focus.is_focused(window)
            && window.last_input_was_keyboard();
        let preview = div()
            .size_full()
            .relative()
            .px_2()
            .py(rems(0.375))
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(rems(0.6875))
            .line_height(relative(1.4))
            .whitespace_nowrap()
            .text_color(palette.foreground)
            .child(sample(&palette))
            .when(in_use, |preview| {
                preview.child(
                    div()
                        .absolute()
                        .right(rems(0.375))
                        .bottom(rems(0.375))
                        .flex()
                        .items_center()
                        .h(rems(1.25))
                        .px(rems(0.375))
                        .rounded_sm()
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.toolbar)
                        .child(mode_icon(dark, palette.icon)),
                )
            });
        let card = div()
            .id(choice.id.clone())
            .role(Role::ListBoxOption)
            .aria_label(choice.name.clone())
            .aria_selected(in_use)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(row.choices.len())
            .flex_shrink_0()
            .w(rems(CARD_WIDTH))
            .h(rems(CARD_HEIGHT))
            .p(px(2.))
            .border_2()
            .border_color(cx.theme().transparent)
            .rounded_md()
            .when(!in_use, |card| {
                card.cursor_pointer()
                    .hover(|card| card.border_color(cx.theme().border))
            })
            .when(focused, |card| card.border_color(cx.theme().link))
            .on_click(cx.listener(move |this, _, _, cx| this.choose(dark, index, cx)))
            .when_some(
                match &choice.extension {
                    Some(extension) => Some(format!("{} ({extension})", choice.name).into()),
                    // Longer names can be cut off.
                    None => (choice.name.chars().count() > 14).then(|| choice.name.clone()),
                },
                |card, text: SharedString| {
                    card.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                },
            )
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded_sm()
                    .border_1()
                    .border_color(cx.theme().border.opacity(0.5))
                    .bg(palette.background)
                    .child(div().flex_1().min_h_0().overflow_hidden().child(preview))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .h(rems(1.375))
                            .bg(palette.toolbar)
                            .text_color(palette.ui_foreground)
                            .text_xs()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(choice.name.clone()),
                            )
                            .when(choice.is_saved(), |name| {
                                name.child(
                                    icon_button("delete-theme", "Delete theme", cx)
                                        .size(rems(1.25))
                                        .p(rems(0.125))
                                        .child(
                                            Icon::default()
                                                .data(include_bytes!(
                                                    "../../../assets/icons/delete.svg"
                                                ))
                                                .size_4()
                                                .text_color(palette.icon),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.remove(dark, index, cx);
                                        })),
                                )
                            }),
                    ),
            );
        Some(card)
    }

    fn page_button(&self, dark: bool, forward: bool, cx: &mut Context<Self>) -> Button {
        let scroll = &self.row(dark).scroll;
        let offset = scroll.offset().x;
        let end = -scroll.max_offset().x;
        let step = self.visible as f32 * (CARD_WIDTH + GAP);
        let (id, label, icon) = if forward {
            (
                "next-themes",
                "Next themes",
                include_bytes!("../../../assets/icons/chevron-right.svg").as_slice(),
            )
        } else {
            (
                "previous-themes",
                "Previous themes",
                include_bytes!("../../../assets/icons/chevron-left.svg").as_slice(),
            )
        };
        icon_button(id, label, cx)
            .size(rems(1.5))
            .p(rems(0.25))
            .disabled(if forward {
                offset <= end
            } else {
                offset >= px(0.)
            })
            .child(Icon::default().data(icon).size_4())
            .on_click(cx.listener(move |this, _, window, cx| {
                let step = window.rem_size() * if forward { -step } else { step };
                let scroll = &this.row(dark).scroll;
                let mut offset = scroll.offset();
                offset.x = (offset.x + step).clamp(end, px(0.));
                scroll.set_offset(offset);
                cx.notify();
            }))
    }

    /// The scrolling part of a row.
    fn list(
        &self,
        dark: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let row = self.row(dark);
        let pinned = usize::from(self.pinned);
        let count = row.choices.len() - pinned;
        let list = div()
            .relative()
            .flex_1()
            .min_w_0()
            // With room for the scrollbar
            .h(rems(CARD_HEIGHT + 0.875));
        if count == 0 {
            let searching = cx.global::<FoundThemes>().progress == Progress::Searching;
            return list.flex().items_center().justify_center().text_xs().when(
                !searching,
                |list| {
                    list.child(if dark {
                        "No other dark theme matches"
                    } else {
                        "No other light theme matches"
                    })
                },
            );
        }
        let offset = row.scroll.offset().x;
        let rem = window.rem_size();
        let sizes = Rc::new(vec![size(rem * CARD_WIDTH, rem * CARD_HEIGHT); count]);
        list.child(
            h_virtual_list(
                cx.entity(),
                "theme-cards",
                sizes,
                move |this, range: Range<usize>, window, cx| {
                    let row = this.row(dark);
                    let new_offset = row.scroll.offset().x;
                    if new_offset != offset {
                        // For the state of the page buttons
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                    if new_offset < px(0.) && pinned + range.end + this.visible >= row.choices.len()
                    {
                        cx.defer(FoundThemes::search_more);
                    }
                    range
                        .filter_map(|ix| this.card(dark, pinned + ix, window, cx))
                        .collect()
                },
            )
            .track_scroll(&row.scroll)
            // Lets a mouse wheel scroll the row.
            .overflow_y_hidden()
            .gap(rems(GAP))
            .pb(rems(0.875)),
        )
        .child(Scrollbar::horizontal(&row.scroll))
    }

    fn render_row(
        &self,
        dark: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let row = self.row(dark);
        let title = if dark { "Dark themes" } else { "Light themes" };
        let pages = row.choices.len() - usize::from(self.pinned) > self.visible;
        div()
            .id(title)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(rems(1.5))
                    .text_sm()
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .when(pages, |heading| {
                        heading
                            .child(self.page_button(dark, false, cx))
                            .child(self.page_button(dark, true, cx))
                    }),
            )
            .child(
                div()
                    .id("themes")
                    .track_focus(&row.focus)
                    .role(Role::ListBox)
                    .aria_label(title)
                    .on_key_down(cx.listener(move |this, event, window, cx| {
                        this.navigate(dark, event, window, cx);
                    }))
                    .flex()
                    .gap(rems(GAP))
                    .when(self.pinned, |themes| {
                        themes.children(self.card(dark, 0, window, cx))
                    })
                    .child(self.list(dark, window, cx)),
            )
    }
}

fn mode_icon(dark: bool, color: Hsla) -> Icon {
    Icon::default()
        .data(if dark {
            include_bytes!("../../../assets/icons/dark-theme.svg").as_slice()
        } else {
            include_bytes!("../../../assets/icons/light-theme.svg").as_slice()
        })
        .size(rems(0.875))
        .text_color(color)
}

/// Not a tab stop, because the keys of the list do the same.
fn icon_button(id: &'static str, label: &'static str, cx: &App) -> Button {
    Button::new(id)
        .cursor_pointer()
        .tab_stop(false)
        .with_size(Size::XSmall)
        .custom(crate::toolbar_button_style(cx))
        .accessibility_label(label)
        .tooltip(label)
}

/// A few lines of JSON5 in the colors of a theme.
fn sample(palette: &Palette) -> StyledText {
    let parts = [
        ("{ ", "punctuation.bracket"),
        ("// Comment", "comment"),
        ("\n  ", ""),
        ("name", "property"),
        (": ", "operator"),
        ("'text'", "string"),
        (",", "punctuation.delimiter"),
        ("\n  ", ""),
        ("size", "property"),
        (": ", "operator"),
        ("42.5", "number"),
        (",", "punctuation.delimiter"),
        ("\n  ", ""),
        ("open", "property"),
        (": ", "operator"),
        ("true", "boolean"),
        (" }", "punctuation.bracket"),
    ];
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (part, name) in parts {
        let start = text.len();
        text.push_str(part);
        if let Some(style) = palette.style(name) {
            highlights.push((start..text.len(), style));
        }
    }
    StyledText::new(text).with_highlights(highlights)
}

impl Render for ThemePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (width, padding) = panel_size(window);
        let width = width - 2. * padding;
        // On a narrow screen, the themes in use scroll with the others.
        let rest = width - CARD_WIDTH - GAP;
        self.pinned = rest >= CARD_WIDTH + 2. * GAP;
        let list_width = if self.pinned { rest } else { width };
        self.visible = (((list_width + GAP) / (CARD_WIDTH + GAP)) as usize).max(1);
        // Otherwise, scrolling loads the next results.
        let shown = self.visible + usize::from(self.pinned);
        if self.rows.iter().all(|row| row.choices.len() <= shown) {
            cx.defer(FoundThemes::search_more);
        }
        let error = cx.global::<CustomThemes>().error.clone();
        let dark = cx.global::<ColorScheme>().dark;
        let status = match cx.global::<FoundThemes>().progress {
            Progress::Searching => Some("Searching…"),
            Progress::Failed => Some("Search failed"),
            Progress::Done | Progress::More(_) => None,
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                                cx.stop_propagation();
                                this.enter_results(window, cx);
                            }))
                            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                                cx.stop_propagation();
                                this.enter_results(window, cx);
                            }))
                            .child(
                                Input::new(&self.search)
                                    .with_size(Size::Small)
                                    .border_color(cx.theme().border.opacity(0.5))
                                    .font_family(cx.theme().font_family.clone())
                                    .text_color(cx.theme().popover_foreground)
                                    .aria_label("Search themes")
                                    .when_some(status, |input, status| {
                                        input.suffix(
                                            div()
                                                .id("theme-search-status")
                                                .role(Role::Status)
                                                .text_xs()
                                                .child(status),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        crate::bordered_action_button("import-theme", "Import…", cx)
                            .tooltip(
                                "Import themes of VS Code, JetBrains IDEs, Zed, TextMate or Base16",
                            )
                            .on_click(|_, _, _| theme_host::open_theme_picker()),
                    )
                    .child(
                        icon_button(
                            "use-mode",
                            if dark {
                                "Use light mode"
                            } else {
                                "Use dark mode"
                            },
                            cx,
                        )
                        .tab_stop(true)
                        .size(rems(1.5))
                        .p(rems(0.25))
                        .child(mode_icon(dark, palette::get(cx).icon).size_4())
                        .on_click(|_, _, _| theme_host::request_toggle_color_scheme()),
                    ),
            )
            .when_some(error, |this, error| {
                this.child(
                    div()
                        .id("theme-error")
                        .role(Role::Alert)
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
            .children([false, true].map(|dark| self.render_row(dark, window, cx)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_1()
                    .text_xs()
                    .child("Search results are fetched from the")
                    .child(about_link(
                        "open-vsx",
                        "Open VSX Registry",
                        "https://open-vsx.org",
                        &self.registry_focus,
                        window,
                        cx,
                    )),
            )
    }
}
