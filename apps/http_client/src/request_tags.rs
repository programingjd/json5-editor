use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::base::{
    StyledExt as _,
    input::{Enter, InputEvent},
};
use gpui_kit::component::{
    ActiveTheme as _, ColorName, Colorize as _, Disableable as _, Icon, Selectable, Sizable as _,
    Size,
    button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants as _},
    input::{Input, InputState},
    popover::PopoverState,
    scroll::ScrollableElement as _,
};
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Div, ElementId, Entity, Focusable as _, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Point, Render,
    RenderOnce, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, rems,
};
use js_sys::Function;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;

use crate::{buttons::field_input, palette};

const CHECK_ICON: &[u8] = include_bytes!("../../../assets/icons/check.svg");
const PLUS_ICON: &[u8] = include_bytes!("../../../assets/icons/plus.svg");

const COLOR_PICKER_HUES: [ColorName; 10] = [
    ColorName::Neutral,
    ColorName::Red,
    ColorName::Orange,
    ColorName::Amber,
    ColorName::Green,
    ColorName::Teal,
    ColorName::Cyan,
    ColorName::Blue,
    ColorName::Purple,
    ColorName::Pink,
];

const COLOR_PICKER_SCALES: [usize; 6] = [200, 300, 400, 500, 600, 700];

const DEFAULT_TAG_PALETTE: [ColorName; 10] = [
    ColorName::Blue,
    ColorName::Emerald,
    ColorName::Amber,
    ColorName::Purple,
    ColorName::Rose,
    ColorName::Cyan,
    ColorName::Orange,
    ColorName::Indigo,
    ColorName::Teal,
    ColorName::Pink,
];

/// Saved label and normalized `#RRGGBB` background color attached to a request.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct RequestTag {
    pub(super) name: SharedString,
    pub(super) color: SharedString,
}

/// Normalizes a 3- or 6-digit hex color string into uppercase `#RRGGBB`.
pub(super) fn normalize_hex_color(raw: &str) -> Option<SharedString> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        6 => Some(format!("#{}", hex.to_ascii_uppercase()).into()),
        3 => {
            let b = hex.as_bytes();
            let expanded = [b[0], b[0], b[1], b[1], b[2], b[2]];
            let s = std::str::from_utf8(&expanded).expect("ASCII hex digits");
            Some(format!("#{}", s.to_ascii_uppercase()).into())
        }
        _ => None,
    }
}

pub(super) fn default_tag_color_hex(slot: usize) -> SharedString {
    DEFAULT_TAG_PALETTE[slot % DEFAULT_TAG_PALETTE.len()]
        .scale(500)
        .to_hex()
        .into()
}

pub(super) fn parse_tag_color(hex: &str) -> Hsla {
    Hsla::parse_hex(hex).unwrap_or_else(|_| ColorName::Blue.scale(500))
}

/// Chooses dark or light text to preserve contrast against `background`.
pub(super) fn tag_foreground(background: Hsla) -> Hsla {
    let rgb = background.to_rgb();
    let linear = |channel: f32| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b);
    if luminance > 0.30 {
        crate::workspace_tab_foreground()
    } else {
        ColorName::White.scale(500)
    }
}

pub(super) fn parse_stored_tags(raw: &str) -> Vec<RequestTag> {
    let Ok(parsed) = serde_json::from_str::<Vec<RequestTag>>(raw) else {
        return Vec::new();
    };
    let mut tags: Vec<RequestTag> = Vec::new();
    for (index, entry) in parsed.into_iter().enumerate() {
        let name = entry.name.trim();
        if name.is_empty() {
            continue;
        }
        let color = normalize_hex_color(&entry.color)
            .unwrap_or_else(|| default_tag_color_hex(index));
        let normalized = RequestTag {
            name: name.to_owned().into(),
            color,
        };
        if let Some(existing) = tags
            .iter_mut()
            .find(|tag| tag.name.eq_ignore_ascii_case(&normalized.name))
        {
            *existing = normalized;
        } else {
            tags.push(normalized);
        }
    }
    sort_tags(&mut tags);
    tags
}

fn sort_tags(tags: &mut [RequestTag]) {
    tags.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Workspace-wide catalog of tags persisted in `localStorage` for autocomplete.
pub(super) struct TagCatalog {
    tags: Vec<RequestTag>,
    persist: Option<Function>,
}

impl TagCatalog {
    pub(super) fn from_storage(raw: &str, persist: Function) -> Self {
        Self {
            tags: parse_stored_tags(raw),
            persist: Some(persist),
        }
    }

    pub(super) fn tags(&self) -> &[RequestTag] {
        &self.tags
    }

    pub(super) fn find(&self, name: &str) -> Option<&RequestTag> {
        let trimmed = name.trim();
        (!trimmed.is_empty()).then(|| {
            self.tags
                .iter()
                .find(|entry| entry.name.eq_ignore_ascii_case(trimmed))
        })?
    }

    pub(super) fn color_for(&self, name: &str) -> Option<SharedString> {
        self.find(name).map(|tag| tag.color.clone())
    }

    pub(super) fn next_default_color(&self, attached: &[RequestTag]) -> SharedString {
        (0..DEFAULT_TAG_PALETTE.len())
            .map(default_tag_color_hex)
            .find(|candidate| {
                !attached
                    .iter()
                    .any(|tag| tag.color.eq_ignore_ascii_case(candidate))
            })
            .unwrap_or_else(|| default_tag_color_hex(self.tags.len() + attached.len()))
    }

    pub(super) fn remember(&mut self, tag: &RequestTag, cx: &mut Context<Self>) {
        self.upsert(
            &tag.name,
            normalize_hex_color(&tag.color)
                .unwrap_or_else(|| default_tag_color_hex(self.tags.len())),
            false,
            cx,
        );
    }

    pub(super) fn set_color(
        &mut self,
        name: &str,
        color: SharedString,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        let normalized = normalize_hex_color(&color)?;
        self.upsert(name, normalized, true, cx)
    }

    fn upsert(
        &mut self,
        raw_name: &str,
        color: SharedString,
        preserve_existing_name: bool,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        let name = raw_name.trim();
        if name.is_empty() {
            return None;
        }
        let result_color = color.clone();
        if let Some(existing) = self
            .tags
            .iter_mut()
            .find(|entry| entry.name.eq_ignore_ascii_case(name))
        {
            let next_name: SharedString = if preserve_existing_name {
                existing.name.clone()
            } else {
                name.to_owned().into()
            };
            if existing.name == next_name && existing.color == color {
                return Some(result_color);
            }
            existing.name = next_name;
            existing.color = color;
        } else {
            self.tags.push(RequestTag {
                name: name.to_owned().into(),
                color,
            });
        }
        sort_tags(&mut self.tags);
        self.save();
        cx.notify();
        Some(result_color)
    }

    pub(super) fn merge(&mut self, incoming: &[RequestTag], cx: &mut Context<Self>) {
        let mut changed = false;
        for entry in incoming {
            let name = entry.name.trim();
            if name.is_empty()
                || self
                    .tags
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let color = normalize_hex_color(&entry.color)
                .unwrap_or_else(|| default_tag_color_hex(self.tags.len()));
            self.tags.push(RequestTag {
                name: name.to_owned().into(),
                color,
            });
            changed = true;
        }
        if changed {
            sort_tags(&mut self.tags);
            self.save();
            cx.notify();
        }
    }

    pub(super) fn retain_used(
        &mut self,
        used_keys: &HashSet<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !retain_used_tags(&mut self.tags, used_keys) {
            return false;
        }
        self.save();
        cx.notify();
        true
    }

    fn save(&self) {
        let Some(persist) = &self.persist else {
            return;
        };
        if let Ok(json) = serde_json::to_string(&self.tags) {
            let _ = persist.call1(&JsValue::UNDEFINED, &JsValue::from_str(&json));
        }
    }
}

pub(super) struct AutocompleteMatches {
    pub(super) suggestions: Vec<RequestTag>,
    pub(super) create_name: Option<SharedString>,
    pub(super) already_attached: bool,
}

fn rank_autocomplete_tags(tags: &mut [RequestTag], lower_query: &str) {
    if lower_query.is_empty() {
        return;
    }
    tags.sort_by(|a, b| {
        let a_lower = a.name.to_ascii_lowercase();
        let b_lower = b.name.to_ascii_lowercase();
        let a_exact = a_lower == lower_query;
        let b_exact = b_lower == lower_query;
        let a_prefix = a_lower.starts_with(lower_query);
        let b_prefix = b_lower.starts_with(lower_query);
        b_exact
            .cmp(&a_exact)
            .then_with(|| b_prefix.cmp(&a_prefix))
            .then_with(|| a_lower.cmp(&b_lower))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Filters catalog tags by case-insensitive substring match and ranks exact -> prefix -> alpha.
pub(super) fn filter_catalog_tags(catalog: &[RequestTag], query: &str) -> Vec<RequestTag> {
    let trimmed = query.trim();
    let lower_query = trimmed.to_ascii_lowercase();
    let mut filtered: Vec<RequestTag> = catalog
        .iter()
        .filter(|tag| {
            lower_query.is_empty() || tag.name.to_ascii_lowercase().contains(&lower_query)
        })
        .cloned()
        .collect();
    rank_autocomplete_tags(&mut filtered, &lower_query);
    filtered
}

pub(super) fn autocomplete_matches(
    catalog: &[RequestTag],
    attached: &[RequestTag],
    query: &str,
) -> AutocompleteMatches {
    let trimmed = query.trim();
    let already_attached = !trimmed.is_empty()
        && attached
            .iter()
            .any(|tag| tag.name.eq_ignore_ascii_case(trimmed));
    let exact_in_catalog = !trimmed.is_empty()
        && catalog
            .iter()
            .any(|tag| tag.name.eq_ignore_ascii_case(trimmed));

    let suggestions = filter_catalog_tags(catalog, query)
        .into_iter()
        .filter(|tag| {
            !attached
                .iter()
                .any(|existing| existing.name.eq_ignore_ascii_case(&tag.name))
        })
        .collect();

    let create_name = (!trimmed.is_empty() && !already_attached && !exact_in_catalog)
        .then(|| SharedString::from(trimmed.to_owned()));

    AutocompleteMatches {
        suggestions,
        create_name,
        already_attached,
    }
}

fn tag_option_button(id: impl Into<ElementId>, active: bool, cx: &App) -> Button {
    let fg = cx.theme().popover_foreground;
    let selection = palette::get(cx).selection;
    let selected_bg = cx.theme().list_active;
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(fg)
                .hover(selection.opacity(0.35))
                .active(selection.opacity(0.55)),
        )
        .cursor_pointer()
        .with_size(Size::Small)
        .w_full()
        .flex_none()
        .when(active, |button| button.bg(selected_bg))
}

fn tag_option_row(color_hex: &str, name: SharedString) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .size_2p5()
                .flex_none()
                .rounded_full()
                .bg(parse_tag_color(color_hex)),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_left()
                .truncate()
                .child(name),
        )
}

/// Compact read-only tag badge for saved/searched request rows and section headers.
pub(super) fn tag_chip_badge(tag: &RequestTag, catalog: Option<&TagCatalog>) -> Div {
    let color = catalog
        .and_then(|catalog| catalog.color_for(&tag.name))
        .unwrap_or_else(|| tag.color.clone());
    let bg = parse_tag_color(&color);
    let fg = tag_foreground(bg);
    div()
        .flex_none()
        .flex()
        .items_center()
        .px_2p5()
        .py_1()
        .rounded_md()
        .bg(bg)
        .text_color(fg)
        .border_1()
        .border_color(fg.opacity(0.18))
        .child(
            div()
                .text_xs()
                .font_medium()
                .line_height(rems(1.0))
                .max_w(rems(16.))
                .truncate()
                .child(tag.name.clone()),
        )
}

/// Clickable compact tag badge used to open the Tags view filtered to that tag.
pub(super) fn clickable_tag_chip_badge(
    id: impl Into<ElementId>,
    name: SharedString,
    color_hex: &str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    let bg = parse_tag_color(color_hex);
    let fg = tag_foreground(bg);
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(bg)
                .foreground(fg)
                .hover(bg.opacity(0.85))
                .active(bg.opacity(0.75)),
        )
        .cursor_pointer()
        .with_size(Size::XSmall)
        .rounded(ButtonRounded::Small)
        .h(rems(1.125))
        .px_1p5()
        .py_0()
        .border_1()
        .border_color(fg.opacity(0.18))
        .tooltip(format!("Show requests tagged {name}"))
        .accessibility_label(format!("View tag {name}"))
        .child(
            div()
                .text_xs()
                .line_height(rems(1.0))
                .max_w(rems(10.))
                .truncate()
                .child(name),
        )
        .on_click(on_click)
}

fn retain_used_tags(tags: &mut Vec<RequestTag>, used_keys: &HashSet<String>) -> bool {
    let before = tags.len();
    tags.retain(|tag| used_keys.contains(&tag.name.trim().to_ascii_lowercase()));
    tags.len() != before
}

/// Zero-size anchor element used by a controlled tag color picker `Popover`.
#[derive(IntoElement)]
pub(super) struct PopoverAnchor {
    selected: bool,
}

impl PopoverAnchor {
    pub(super) fn new() -> Self {
        Self { selected: false }
    }
}

impl Selectable for PopoverAnchor {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl RenderOnce for PopoverAnchor {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div().w_0().h_full()
    }
}

type ChooseTag = dyn Fn(RequestTag, &mut Window, &mut App);

/// Autocomplete tag picker rendered inside the `+ New tag` popover.
pub(super) struct TagCreator {
    input: Entity<InputState>,
    scroll: ScrollHandle,
    selected_index: usize,
    catalog: Entity<TagCatalog>,
    attached: Vec<RequestTag>,
    default_color: SharedString,
    popover: WeakEntity<PopoverState>,
    on_choose: Rc<ChooseTag>,
    _subscriptions: Vec<Subscription>,
}

impl TagCreator {
    pub(super) fn new(
        catalog: Entity<TagCatalog>,
        attached: Vec<RequestTag>,
        default_color: SharedString,
        popover: WeakEntity<PopoverState>,
        on_choose: impl Fn(RequestTag, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Tag name…"));
        let focus = input.read(cx).focus_handle(cx);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        let input_sub = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.selected_index = 0;
                this.scroll.set_offset(Point::default());
                cx.notify();
            }
        });
        let catalog_sub = cx.observe(&catalog, |_, _, cx| cx.notify());
        Self {
            input,
            scroll: ScrollHandle::new(),
            selected_index: 0,
            catalog,
            attached,
            default_color,
            popover,
            on_choose: Rc::new(on_choose),
            _subscriptions: vec![input_sub, catalog_sub],
        }
    }

    fn matches(&self, cx: &App) -> AutocompleteMatches {
        let query = self.input.read(cx).value();
        autocomplete_matches(self.catalog.read(cx).tags(), &self.attached, &query)
    }

    fn choose(&self, tag: RequestTag, window: &mut Window, cx: &mut App) {
        let _ = self
            .popover
            .update(cx, |state, cx| state.dismiss(window, cx));
        (self.on_choose)(tag, window, cx);
        window.refresh();
    }

    fn activate_selected(&self, window: &mut Window, cx: &mut App) {
        let matches = self.matches(cx);
        let option_count =
            matches.suggestions.len() + usize::from(matches.create_name.is_some());
        if option_count == 0 {
            return;
        }
        let idx = self.selected_index.min(option_count - 1);
        if let Some(existing) = matches.suggestions.get(idx) {
            self.choose(existing.clone(), window, cx);
        } else if let Some(name) = matches.create_name {
            self.choose(
                RequestTag {
                    name,
                    color: self.default_color.clone(),
                },
                window,
                cx,
            );
        }
    }
}

impl Render for TagCreator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let matches = self.matches(cx);
        let option_count =
            matches.suggestions.len() + usize::from(matches.create_name.is_some());
        if option_count == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= option_count {
            self.selected_index = option_count - 1;
        }

        let border = cx.theme().border.opacity(0.5);
        let fg = cx.theme().popover_foreground;
        let muted = cx.theme().muted_foreground;
        let selected_index = self.selected_index;
        let default_color = self.default_color.clone();

        div()
            .id("tag-creator")
            .w_56()
            .font_family(cx.theme().font_family.clone())
            .text_color(fg)
            .flex()
            .flex_col()
            .gap_1()
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                this.activate_selected(window, cx);
            }))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        window.prevent_default();
                        cx.stop_propagation();
                        let _ = this
                            .popover
                            .update(cx, |state, cx| state.dismiss(window, cx));
                        window.refresh();
                    }
                    "up" if option_count > 0 => {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.selected_index = if this.selected_index == 0 {
                            option_count - 1
                        } else {
                            this.selected_index - 1
                        };
                        this.scroll.scroll_to_item(this.selected_index);
                        cx.notify();
                    }
                    "down" if option_count > 0 => {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.selected_index = (this.selected_index + 1) % option_count;
                        this.scroll.scroll_to_item(this.selected_index);
                        cx.notify();
                    }
                    "tab"
                        if !event.keystroke.modifiers.shift
                            && !event.keystroke.modifiers.control
                            && !event.keystroke.modifiers.alt
                            && !event.keystroke.modifiers.platform =>
                    {
                        if let Some(tag) = this.matches(cx).suggestions.get(this.selected_index)
                            && !this
                                .input
                                .read(cx)
                                .value()
                                .trim()
                                .eq_ignore_ascii_case(&tag.name)
                        {
                            window.prevent_default();
                            cx.stop_propagation();
                            let completed = tag.name.clone();
                            this.input.update(cx, |input, cx| {
                                input.set_value(completed, window, cx);
                            });
                            this.selected_index = 0;
                            this.scroll.set_offset(Point::default());
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .border_1()
                    .border_color(border)
                    .rounded(cx.theme().radius)
                    .child(field_input(&self.input, "Tag name")),
            )
            .when(option_count > 0 || matches.already_attached, |creator| {
                creator.child(
                    div()
                        .relative()
                        .w_full()
                        .child(
                            div()
                                .id("tag-creator-options")
                                .w_full()
                                .max_h(rems(13.0))
                                .track_scroll(&self.scroll)
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .children(matches.suggestions.into_iter().enumerate().map(
                                    |(idx, tag)| {
                                        let chosen = tag.clone();
                                        tag_option_button(
                                            ("tag-suggestion", idx),
                                            idx == selected_index,
                                            cx,
                                        )
                                        .accessibility_label(tag.name.clone())
                                        .child(tag_option_row(&tag.color, tag.name))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.choose(chosen.clone(), window, cx);
                                        }))
                                    },
                                ))
                                .when_some(matches.create_name, |list, create_name| {
                                    let create_tag = RequestTag {
                                        name: create_name.clone(),
                                        color: default_color.clone(),
                                    };
                                    let is_selected =
                                        option_count > 0 && selected_index == option_count - 1;
                                    list.child(
                                        tag_option_button(
                                            "create-new-tag-option",
                                            is_selected,
                                            cx,
                                        )
                                        .accessibility_label(format!("Create tag {create_name}"))
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    Icon::default()
                                                        .data(PLUS_ICON)
                                                        .with_size(Size::XSmall),
                                                )
                                                .child(
                                                    div()
                                                        .size_2p5()
                                                        .flex_none()
                                                        .rounded_full()
                                                        .bg(parse_tag_color(&default_color)),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .text_left()
                                                        .truncate()
                                                        .child(format!("Create “{create_name}”")),
                                                ),
                                        )
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.choose(create_tag.clone(), window, cx);
                                        })),
                                    )
                                })
                                .when(matches.already_attached, |list| {
                                    list.child(
                                        div()
                                            .px_2()
                                            .py_1p5()
                                            .text_xs()
                                            .text_color(muted)
                                            .child("Already added to this request"),
                                    )
                                }),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
            })
    }
}

type PickTagName = dyn Fn(SharedString, &mut Window, &mut App);

/// Combo-box tag selector popup for Search's Tags filter section.
pub(super) struct TagPicker {
    input: Entity<InputState>,
    scroll: ScrollHandle,
    selected_index: usize,
    catalog: Entity<TagCatalog>,
    excluded: Vec<SharedString>,
    popover: WeakEntity<PopoverState>,
    on_pick: Rc<PickTagName>,
    _subscriptions: Vec<Subscription>,
}

impl TagPicker {
    pub(super) fn new(
        catalog: Entity<TagCatalog>,
        excluded: Vec<SharedString>,
        popover: WeakEntity<PopoverState>,
        on_pick: impl Fn(SharedString, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter tags…"));
        let focus = input.read(cx).focus_handle(cx);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        let input_sub = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.selected_index = 0;
                this.scroll.set_offset(Point::default());
                cx.notify();
            }
        });
        let catalog_sub = cx.observe(&catalog, |_, _, cx| cx.notify());
        Self {
            input,
            scroll: ScrollHandle::new(),
            selected_index: 0,
            catalog,
            excluded,
            popover,
            on_pick: Rc::new(on_pick),
            _subscriptions: vec![input_sub, catalog_sub],
        }
    }

    fn filtered(&self, cx: &App) -> Vec<RequestTag> {
        let query = self.input.read(cx).value();
        filter_catalog_tags(self.catalog.read(cx).tags(), &query)
            .into_iter()
            .filter(|tag| {
                !self
                    .excluded
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&tag.name))
            })
            .collect()
    }

    fn pick(&self, name: SharedString, window: &mut Window, cx: &mut App) {
        let _ = self
            .popover
            .update(cx, |state, cx| state.dismiss(window, cx));
        (self.on_pick)(name, window, cx);
        window.refresh();
    }

    fn activate_selected(&self, window: &mut Window, cx: &mut App) {
        let options = self.filtered(cx);
        if let Some(tag) = options.get(self.selected_index.min(options.len().saturating_sub(1))) {
            self.pick(tag.name.clone(), window, cx);
        }
    }
}

impl Render for TagPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let options = self.filtered(cx);
        let option_count = options.len();
        if option_count == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= option_count {
            self.selected_index = option_count - 1;
        }

        let query = self.input.read(cx).value();
        let catalog_empty = self.catalog.read(cx).tags().is_empty();
        let border = cx.theme().border.opacity(0.5);
        let fg = cx.theme().popover_foreground;
        let muted = cx.theme().muted_foreground;
        let selected_index = self.selected_index;

        div()
            .id("tag-picker")
            .w_56()
            .font_family(cx.theme().font_family.clone())
            .text_color(fg)
            .flex()
            .flex_col()
            .gap_1()
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                this.activate_selected(window, cx);
            }))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        window.prevent_default();
                        cx.stop_propagation();
                        let _ = this
                            .popover
                            .update(cx, |state, cx| state.dismiss(window, cx));
                        window.refresh();
                    }
                    "up" if option_count > 0 => {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.selected_index = if this.selected_index == 0 {
                            option_count - 1
                        } else {
                            this.selected_index - 1
                        };
                        this.scroll.scroll_to_item(this.selected_index);
                        cx.notify();
                    }
                    "down" if option_count > 0 => {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.selected_index = (this.selected_index + 1) % option_count;
                        this.scroll.scroll_to_item(this.selected_index);
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .border_1()
                    .border_color(border)
                    .rounded(cx.theme().radius)
                    .child(field_input(&self.input, "Filter tags")),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("tag-picker-options")
                            .w_full()
                            .max_h(rems(13.0))
                            .track_scroll(&self.scroll)
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(options.into_iter().enumerate().map(|(idx, tag)| {
                                let name = tag.name.clone();
                                tag_option_button(
                                    ("tag-picker-option", idx),
                                    idx == selected_index,
                                    cx,
                                )
                                .accessibility_label(tag.name.clone())
                                .child(tag_option_row(&tag.color, tag.name))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick(name.clone(), window, cx);
                                }))
                            }))
                            .when(option_count == 0, |list| {
                                list.child(
                                    div()
                                        .px_2()
                                        .py_1p5()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(if catalog_empty {
                                            "No tags yet"
                                        } else {
                                            let trimmed = query.trim();
                                            if trimmed.is_empty() {
                                                "All tags selected"
                                            } else if self
                                                .excluded
                                                .iter()
                                                .any(|name| name.eq_ignore_ascii_case(trimmed))
                                            {
                                                "Already selected"
                                            } else {
                                                "No matching tags"
                                            }
                                        }),
                                )
                            }),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

type PickColor = dyn Fn(SharedString, &mut Window, &mut App);

/// Swatch palette grid + hex input popover for changing a tag's color.
pub(super) struct TagColorPicker {
    current_hex: SharedString,
    hex_input: Entity<InputState>,
    popover: WeakEntity<PopoverState>,
    on_pick: Rc<PickColor>,
    _subscription: Subscription,
}

impl TagColorPicker {
    pub(super) fn new(
        current_hex: SharedString,
        popover: WeakEntity<PopoverState>,
        on_pick: impl Fn(SharedString, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = normalize_hex_color(&current_hex)
            .unwrap_or_else(|| default_tag_color_hex(0));
        let hex_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("#RRGGBB")
                .default_value(initial.clone())
        });
        let subscription = cx.subscribe(&hex_input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            current_hex: initial,
            hex_input,
            popover,
            on_pick: Rc::new(on_pick),
            _subscription: subscription,
        }
    }

    fn pick(&self, hex: SharedString, window: &mut Window, cx: &mut App) {
        let _ = self
            .popover
            .update(cx, |state, cx| state.dismiss(window, cx));
        (self.on_pick)(hex, window, cx);
        window.refresh();
    }
}

impl Render for TagColorPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let parsed_hex = normalize_hex_color(&self.hex_input.read(cx).value());
        let preview_color = parse_tag_color(parsed_hex.as_deref().unwrap_or(&self.current_hex));
        let border = cx.theme().border.opacity(0.6);
        let ring = cx.theme().ring;

        div()
            .id("tag-color-picker")
            .w(rems(14.5))
            .font_family(cx.theme().font_family.clone())
            .flex()
            .flex_col()
            .gap_2()
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                if let Some(hex) = normalize_hex_color(&this.hex_input.read(cx).value()) {
                    cx.stop_propagation();
                    this.pick(hex, window, cx);
                }
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    let _ = this
                        .popover
                        .update(cx, |state, cx| state.dismiss(window, cx));
                    window.refresh();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(COLOR_PICKER_SCALES.into_iter().map(|scale| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .children(COLOR_PICKER_HUES.into_iter().map(|hue| {
                                let hsla = hue.scale(scale);
                                let hex: SharedString = hsla.to_hex().into();
                                let fg = tag_foreground(hsla);
                                let selected = hex.eq_ignore_ascii_case(&self.current_hex);
                                let label = format!("{hue} {scale}");
                                let pick_hex = hex.clone();
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tag-swatch-{hue}-{scale}"
                                ))))
                                .custom(
                                    ButtonCustomVariant::new(cx)
                                        .color(hsla)
                                        .foreground(fg)
                                        .hover(hsla.opacity(0.85))
                                        .active(hsla),
                                )
                                .cursor_pointer()
                                .bg(hsla)
                                .with_size(Size::XSmall)
                                .size(rems(1.125))
                                .p_0()
                                .rounded_sm()
                                .border_1()
                                .border_color(if selected { ring } else { fg.opacity(0.22) })
                                .when(selected, |button| {
                                    button.child(
                                        Icon::default()
                                            .data(CHECK_ICON)
                                            .with_size(Size::XSmall)
                                            .text_color(fg),
                                    )
                                })
                                .tooltip(label.clone())
                                .accessibility_label(format!("{label} ({hex})"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pick(pick_hex.clone(), window, cx);
                                }))
                            }))
                    })),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(border)
                    .pt_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .size_6()
                            .flex_none()
                            .rounded_sm()
                            .border_1()
                            .border_color(border)
                            .bg(preview_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .border_1()
                            .border_color(border)
                            .rounded(cx.theme().radius)
                            .child(
                                Input::new(&self.hex_input)
                                    .with_size(Size::XSmall)
                                    .appearance(false)
                                    .bordered(false)
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .aria_label("Hex color")
                                    .w_full(),
                            ),
                    )
                    .child(
                        Button::new("apply-tag-hex-color")
                            .cursor_pointer()
                            .with_size(Size::XSmall)
                            .label("Apply")
                            .disabled(parsed_hex.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(hex) =
                                    normalize_hex_color(&this.hex_input.read(cx).value())
                                {
                                    this.pick(hex, window, cx);
                                }
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_valid_hex_colors_and_rejects_invalid_ones() {
        assert_eq!(normalize_hex_color(" #3b82f6 "), Some("#3B82F6".into()));
        assert_eq!(normalize_hex_color("0af"), Some("#00AAFF".into()));
        assert_eq!(normalize_hex_color("#AbC"), Some("#AABBCC".into()));
        assert_eq!(normalize_hex_color("#12345"), None);
        assert_eq!(normalize_hex_color("#12345678"), None);
        assert_eq!(normalize_hex_color("xyz"), None);
        assert_eq!(normalize_hex_color(""), None);
    }

    #[test]
    fn parses_stored_tags_dedupes_sorts_and_falls_back_on_bad_color() {
        let raw = r##"[
            {"name":" beta ","color":"#abc"},
            {"name":"","color":"#111111"},
            {"name":"Alpha","color":"not-hex"},
            {"name":"BETA","color":"#112233"}
        ]"##;
        let tags = parse_stored_tags(raw);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].name, "Alpha");
        assert_eq!(tags[0].color, default_tag_color_hex(2));
        assert_eq!(tags[1].name, "BETA");
        assert_eq!(tags[1].color, "#112233");
        assert!(parse_stored_tags("invalid json").is_empty());
    }

    #[test]
    fn autocomplete_and_filter_catalog_tags_rank_matches_and_offer_creation() {
        let catalog = vec![
            RequestTag {
                name: "Auth".into(),
                color: "#3B82F6".into(),
            },
            RequestTag {
                name: "AuthV2".into(),
                color: "#6366F1".into(),
            },
            RequestTag {
                name: "OAuth".into(),
                color: "#10B981".into(),
            },
            RequestTag {
                name: "Production".into(),
                color: "#EF4444".into(),
            },
        ];
        let attached = vec![RequestTag {
            name: "production".into(),
            color: "#EF4444".into(),
        }];

        let empty_query = autocomplete_matches(&catalog, &attached, "");
        assert_eq!(
            empty_query
                .suggestions
                .iter()
                .map(|tag| tag.name.as_ref())
                .collect::<Vec<_>>(),
            ["Auth", "AuthV2", "OAuth"]
        );
        assert_eq!(empty_query.create_name, None);
        assert!(!empty_query.already_attached);

        let auth_query = autocomplete_matches(&catalog, &attached, "au");
        assert_eq!(
            auth_query
                .suggestions
                .iter()
                .map(|tag| tag.name.as_ref())
                .collect::<Vec<_>>(),
            ["Auth", "AuthV2", "OAuth"]
        );
        assert_eq!(auth_query.create_name.as_deref(), Some("au"));
        assert!(!auth_query.already_attached);

        let exact_catalog = autocomplete_matches(&catalog, &attached, "auth");
        assert_eq!(
            exact_catalog
                .suggestions
                .iter()
                .map(|tag| tag.name.as_ref())
                .collect::<Vec<_>>(),
            ["Auth", "AuthV2", "OAuth"]
        );
        assert_eq!(exact_catalog.create_name, None);
        assert!(!exact_catalog.already_attached);

        let dup_attached = autocomplete_matches(&catalog, &attached, "Prod");
        assert!(dup_attached.suggestions.is_empty());
        assert_eq!(dup_attached.create_name.as_deref(), Some("Prod"));

        let exact_attached = autocomplete_matches(&catalog, &attached, "Production");
        assert!(exact_attached.suggestions.is_empty());
        assert_eq!(exact_attached.create_name, None);
        assert!(exact_attached.already_attached);

        assert_eq!(
            filter_catalog_tags(&catalog, "pro")
                .iter()
                .map(|tag| tag.name.as_ref())
                .collect::<Vec<_>>(),
            ["Production"]
        );
        assert_eq!(filter_catalog_tags(&catalog, "").len(), 4);
    }

    #[test]
    fn retain_used_tags_prunes_unused_case_insensitively() {
        let mut tags = vec![
            RequestTag {
                name: "Auth".into(),
                color: "#3B82F6".into(),
            },
            RequestTag {
                name: "Stale".into(),
                color: "#EF4444".into(),
            },
            RequestTag {
                name: "Billing".into(),
                color: "#10B981".into(),
            },
        ];
        let used = HashSet::from(["auth".to_owned(), "BILLING".to_owned()]);
        assert!(retain_used_tags(&mut tags, &used));
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].name, "Auth");
        assert_eq!(tags[1].name, "Billing");
        assert!(!retain_used_tags(&mut tags, &used));
    }
}
