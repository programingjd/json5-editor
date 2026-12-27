use std::cmp::Ordering;

use gpui_kit::base::{
    ElementExt as _, FocusTrapElement as _, SelectableText, TextSelection, TextSelectionHandle,
    TextSelectionScopeId, UnfocusedCursorExt as _, input::Copy,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    table::{Column, ColumnSort, DataTable, TableDelegate, TableState},
    toolbar::Toolbar,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, CursorStyle, Entity, FocusHandle,
    Focusable as _, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, accesskit::Role, div, prelude::FluentBuilder as _, px, rems,
};

use crate::{
    DETAIL_PANE_MAX_WIDTH_REMS,
    body_toolbar::toolbar_button_style,
    buttons::{action_button, field_button, field_button_icon, modal_overlay, small_icon},
    palette,
};

const CONTEXT: &str = "ResponseCookies";
const COL_SELECT: usize = 0;
const COL_NAME: usize = 1;
const COL_VALUE: usize = 2;
const COL_DOMAIN: usize = 3;
const COL_PATH: usize = 4;
const COL_HTTP_ONLY: usize = 5;
const COL_SECURE: usize = 6;
const COLUMN_COUNT: usize = 7;
const DEFAULT_COLUMN_WIDTHS: [f32; COLUMN_COUNT] = [34.0, 140.0, 220.0, 150.0, 100.0, 92.0, 82.0];
const CELL_HORIZONTAL_PADDING: Pixels = px(12.0);
const VALUE_FONT_SIZE_REMS: f32 = 0.875;
const CHECK_ICON: &[u8] = include_bytes!("../../../assets/icons/check.svg");
const CLOSE_ICON: &[u8] = include_bytes!("../../../assets/icons/close.svg");
const COPY_ICON: &[u8] = include_bytes!("../../../assets/icons/copy.svg");

fn copy_selection(window: &mut Window, cx: &mut App) {
    let text = TextSelection::selected_text(window, cx);
    if !text.is_empty() {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.stop_propagation();
    }
}

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-c", Copy, Some(CONTEXT)),
        KeyBinding::new("cmd-c", Copy, Some(CONTEXT)),
    ]);
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedCookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    http_only: bool,
    secure: bool,
}

fn parse_set_cookie(raw: &str) -> Option<ParsedCookie> {
    let mut parts = raw.split(';');
    let pair = parts.next()?;
    let (name, value) = match pair.split_once('=') {
        Some((name, value)) => (name.trim(), value.trim()),
        None => ("", pair.trim()),
    };
    if name.is_empty() && value.is_empty() {
        return None;
    }

    let mut cookie = ParsedCookie {
        name: name.to_owned(),
        value: value.to_owned(),
        domain: String::new(),
        path: String::new(),
        http_only: false,
        secure: false,
    };

    for segment in parts {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let (attr_name, attr_value) = match segment.split_once('=') {
            Some((name, value)) => (name.trim(), Some(value.trim())),
            None => (segment, None),
        };
        if attr_name.eq_ignore_ascii_case("secure") {
            cookie.secure = true;
        } else if attr_name.eq_ignore_ascii_case("httponly") {
            cookie.http_only = true;
        } else if attr_name.eq_ignore_ascii_case("domain") {
            if let Some(value) = attr_value
                && !value.is_empty()
            {
                cookie.domain = value.to_owned();
            }
        } else if attr_name.eq_ignore_ascii_case("path")
            && let Some(value) = attr_value
            && !value.is_empty()
        {
            cookie.path = value.to_owned();
        }
    }

    Some(cookie)
}

fn parse_response_cookies(headers: &[(String, String)]) -> Vec<ParsedCookie> {
    headers
        .iter()
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| parse_set_cookie(value))
        .collect()
}

fn format_cookies_json<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut ordered: Vec<(&'a str, &'a str)> = Vec::new();
    for (key, value) in pairs {
        if let Some(existing) = ordered
            .iter_mut()
            .find(|(existing_key, _)| *existing_key == key)
        {
            existing.1 = value;
        } else {
            ordered.push((key, value));
        }
    }
    if ordered.is_empty() {
        return "{}".to_owned();
    }
    let mut json = String::from("{\n");
    for (index, (key, value)) in ordered.iter().enumerate() {
        if index > 0 {
            json.push_str(",\n");
        }
        json.push_str("  ");
        json.push_str(&serde_json::to_string(key).expect("JSON cookie key"));
        json.push_str(": ");
        json.push_str(&serde_json::to_string(value).expect("JSON cookie value"));
    }
    json.push_str("\n}");
    json
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Name,
    Value,
    Domain,
    Path,
    HttpOnly,
    Secure,
}

impl SortColumn {
    fn from_col_ix(col_ix: usize) -> Option<Self> {
        match col_ix {
            COL_NAME => Some(Self::Name),
            COL_VALUE => Some(Self::Value),
            COL_DOMAIN => Some(Self::Domain),
            COL_PATH => Some(Self::Path),
            COL_HTTP_ONLY => Some(Self::HttpOnly),
            COL_SECURE => Some(Self::Secure),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct SortKey<'a> {
    id: usize,
    name: &'a str,
    value: &'a str,
    domain: &'a str,
    path: &'a str,
    http_only: bool,
    secure: bool,
}

fn compare_text_case_insensitive(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

fn compare_sort_keys(
    a: SortKey<'_>,
    b: SortKey<'_>,
    column: SortColumn,
    direction: ColumnSort,
) -> Ordering {
    if direction == ColumnSort::Default {
        return a.id.cmp(&b.id);
    }
    let primary = match column {
        SortColumn::Name => compare_text_case_insensitive(a.name, b.name),
        SortColumn::Value => compare_text_case_insensitive(a.value, b.value),
        SortColumn::Domain => compare_text_case_insensitive(a.domain, b.domain),
        SortColumn::Path => compare_text_case_insensitive(a.path, b.path),
        SortColumn::HttpOnly => a.http_only.cmp(&b.http_only),
        SortColumn::Secure => a.secure.cmp(&b.secure),
    };
    let ordered = match direction {
        ColumnSort::Ascending => primary,
        ColumnSort::Descending => primary.reverse(),
        ColumnSort::Default => Ordering::Equal,
    };
    ordered
        .then_with(|| compare_text_case_insensitive(a.name, b.name))
        .then_with(|| a.id.cmp(&b.id))
}

fn sort_indices_with<'a, T: 'a>(
    items: &'a [T],
    indices: &mut [usize],
    column: SortColumn,
    direction: ColumnSort,
    key_fn: impl Fn(usize, &'a T) -> SortKey<'a>,
) {
    indices.sort_by(|&a_id, &b_id| {
        compare_sort_keys(
            key_fn(a_id, &items[a_id]),
            key_fn(b_id, &items[b_id]),
            column,
            direction,
        )
    });
}

fn default_columns() -> Vec<Column> {
    vec![
        Column::new("select", "")
            .width(px(DEFAULT_COLUMN_WIDTHS[COL_SELECT]))
            .min_width(px(DEFAULT_COLUMN_WIDTHS[COL_SELECT]))
            .resizable(false)
            .movable(false)
            .selectable(false)
            .fixed_left()
            .p_0(),
        Column::new("name", "Name")
            .width(px(DEFAULT_COLUMN_WIDTHS[COL_NAME]))
            .min_width(px(70.))
            .sortable()
            .resizable(true),
        Column::new("value", "Value")
            .width(px(DEFAULT_COLUMN_WIDTHS[COL_VALUE]))
            .min_width(px(90.))
            .sortable()
            .resizable(true),
        Column::new("domain", "Domain")
            .width(px(DEFAULT_COLUMN_WIDTHS[COL_DOMAIN]))
            .min_width(px(75.))
            .sortable()
            .resizable(true),
        Column::new("path", "Path")
            .width(px(DEFAULT_COLUMN_WIDTHS[COL_PATH]))
            .min_width(px(65.))
            .sortable()
            .resizable(true),
        Column::new("http_only", "HttpOnly")
            .width(px(DEFAULT_COLUMN_WIDTHS[COL_HTTP_ONLY]))
            .min_width(px(82.))
            .max_width(px(120.))
            .sortable()
            .resizable(true)
            .text_center(),
        Column::new("secure", "Secure")
            .width(px(DEFAULT_COLUMN_WIDTHS[COL_SECURE]))
            .min_width(px(72.))
            .max_width(px(110.))
            .sortable()
            .resizable(true)
            .text_center(),
    ]
}

struct Cookie {
    selected: bool,
    name: SharedString,
    value: SharedString,
    domain: SharedString,
    path: SharedString,
    http_only: bool,
    secure: bool,
    search_text: String,
    name_selection: TextSelectionHandle,
    value_selection: TextSelectionHandle,
    domain_selection: TextSelectionHandle,
    path_selection: TextSelectionHandle,
}

impl Cookie {
    fn sort_key(&self, id: usize) -> SortKey<'_> {
        SortKey {
            id,
            name: self.name.as_str(),
            value: self.value.as_str(),
            domain: self.domain.as_str(),
            path: self.path.as_str(),
            http_only: self.http_only,
            secure: self.secure,
        }
    }
}

struct CookieTextCell<'a> {
    row_ix: usize,
    id: usize,
    col_ix: usize,
    text_prefix: &'static str,
    button_prefix: &'static str,
    cursor_prefix: &'static str,
    order_offset: u64,
    mono: bool,
    text: SharedString,
    selection: &'a TextSelectionHandle,
    modal_title: SharedString,
    accessibility_label: String,
}

struct CookieTableDelegate {
    cookies: Vec<Cookie>,
    visible: Vec<usize>,
    query: String,
    sort: Option<(SortColumn, ColumnSort)>,
    columns: Vec<Column>,
    col_widths: [Pixels; COLUMN_COUNT],
    focus: FocusHandle,
    owner: WeakEntity<ResponseCookies>,
}

impl CookieTableDelegate {
    fn new(focus: FocusHandle, owner: WeakEntity<ResponseCookies>) -> Self {
        Self {
            cookies: Vec::new(),
            visible: Vec::new(),
            query: String::new(),
            sort: None,
            columns: default_columns(),
            col_widths: DEFAULT_COLUMN_WIDTHS.map(px),
            focus,
            owner,
        }
    }

    fn set_headers(&mut self, headers: &[(String, String)], cx: &mut App) {
        self.cookies = parse_response_cookies(headers)
            .into_iter()
            .map(|parsed| {
                let mut search_text = format!(
                    "{}={} {} {}",
                    parsed.name, parsed.value, parsed.domain, parsed.path
                );
                if parsed.http_only {
                    search_text.push_str(" httponly http-only");
                }
                if parsed.secure {
                    search_text.push_str(" secure");
                }
                let selections = [
                    &parsed.name,
                    &parsed.value,
                    &parsed.domain,
                    &parsed.path,
                ]
                .map(|text| {
                    let selection = TextSelectionHandle::new(text.clone(), cx);
                    let focus = self.focus.clone();
                    selection.focus_with(move |window, cx| focus.focus(window, cx), cx);
                    selection
                });
                let [name_selection, value_selection, domain_selection, path_selection] =
                    selections;
                Cookie {
                    selected: false,
                    name: parsed.name.into(),
                    value: parsed.value.into(),
                    domain: parsed.domain.into(),
                    path: parsed.path.into(),
                    http_only: parsed.http_only,
                    secure: parsed.secure,
                    search_text: search_text.to_lowercase(),
                    name_selection,
                    value_selection,
                    domain_selection,
                    path_selection,
                }
            })
            .collect();
        self.rebuild_visible();
    }

    fn set_query(&mut self, query: &str) {
        self.query = query.to_lowercase();
        self.rebuild_visible();
    }

    fn rebuild_visible(&mut self) {
        self.visible = self
            .cookies
            .iter()
            .enumerate()
            .filter_map(|(index, cookie)| cookie.search_text.contains(&self.query).then_some(index))
            .collect();
        if let Some((column, direction)) = self.sort
            && direction != ColumnSort::Default
        {
            sort_indices_with(
                &self.cookies,
                &mut self.visible,
                column,
                direction,
                |id, cookie| cookie.sort_key(id),
            );
        }
    }

    fn set_selected(&mut self, id: usize, selected: bool) {
        if let Some(cookie) = self.cookies.get_mut(id) {
            cookie.selected = selected;
        }
    }

    fn visible_selection_counts(&self) -> (usize, usize) {
        let selected = self
            .visible
            .iter()
            .filter(|&&id| self.cookies[id].selected)
            .count();
        (self.visible.len(), selected)
    }

    fn visible_count(&self) -> usize {
        self.visible.len()
    }

    fn selected_count(&self) -> usize {
        self.cookies.iter().filter(|cookie| cookie.selected).count()
    }

    fn toggle_all_visible(&mut self) {
        let (visible_count, visible_selected) = self.visible_selection_counts();
        if visible_count == 0 {
            return;
        }
        let next_selected = visible_selected < visible_count;
        for &id in &self.visible {
            self.cookies[id].selected = next_selected;
        }
    }

    fn selected_cookies_json(&self) -> Option<String> {
        let pairs: Vec<_> = self
            .cookies
            .iter()
            .filter(|cookie| cookie.selected)
            .map(|cookie| (cookie.name.as_str(), cookie.value.as_str()))
            .collect();
        (!pairs.is_empty()).then(|| format_cookies_json(pairs))
    }

    fn field_title(cookie: &Cookie, fallback: &'static str, label: &str) -> SharedString {
        if cookie.name.is_empty() {
            fallback.into()
        } else {
            format!("{} ({label})", cookie.name).into()
        }
    }

    fn render_text_cell(&self, spec: CookieTextCell<'_>, window: &Window, cx: &App) -> AnyElement {
        let font_family = if spec.mono {
            cx.theme().mono_font_family.clone()
        } else {
            cx.theme().font_family.clone()
        };
        let rem = window.rem_size();
        let available = (self.col_widths[spec.col_ix] - CELL_HORIZONTAL_PADDING).max(px(0.0));
        let overflows = !spec.text.is_empty() && {
            let mut style = window.text_style();
            style.font_family = font_family.clone();
            let line = window.text_system().layout_line(
                &spec.text,
                rem * VALUE_FONT_SIZE_REMS,
                &[style.to_run(spec.text.len())],
                None,
            );
            line.width > available
        };

        let content = if overflows {
            let modal_title = spec.modal_title;
            let modal_value = spec.text.clone();
            let owner = self.owner.clone();
            let button = Button::new((spec.button_prefix, spec.id))
                .text()
                .w_full()
                .min_w_0()
                .p_0()
                .h_6()
                .cursor_pointer()
                .accessibility_label(spec.accessibility_label)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .text_left()
                        .text_size(rems(VALUE_FONT_SIZE_REMS))
                        .child(spec.text),
                )
                .on_click(move |_, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.open_value(modal_title.clone(), modal_value.clone(), window, cx);
                    });
                });
            div()
                .id((spec.cursor_prefix, spec.id))
                .w_full()
                .min_w_0()
                .cursor_pointer()
                .child(button)
                .track_unfocused_cursor()
                .into_any_element()
        } else {
            SelectableText::with_handle(
                (spec.text_prefix, spec.id),
                spec.selection.clone(),
                spec.text,
            )
            .document_order(spec.row_ix as u64 * 4 + spec.order_offset)
            .selection_color(cx.theme().selection)
            .into_any_element()
        };

        div()
            .id((spec.text_prefix, spec.id + 1_000_000))
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_left()
            .when(!overflows, |cell| cell.cursor(CursorStyle::IBeam))
            .when(spec.mono, |cell| {
                cell.font_family(font_family)
                    .text_size(rems(VALUE_FONT_SIZE_REMS))
            })
            .child(content)
            .track_unfocused_cursor()
            .into_any_element()
    }

    fn flag_cell(id: usize, id_prefix: &'static str, label: &'static str, enabled: bool, cx: &App) -> AnyElement {
        div()
            .id((id_prefix, id))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_default()
            .aria_label(format!("{label}: {}", if enabled { "yes" } else { "no" }))
            .when(enabled, |cell| {
                cell.child(small_icon(CHECK_ICON, cx.theme().foreground))
            })
            .track_unfocused_cursor()
            .into_any_element()
    }
}

impl TableDelegate for CookieTableDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.visible.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        TextSelection::clear(window, cx);
        let Some(column) = SortColumn::from_col_ix(col_ix) else {
            return;
        };
        for (ix, col) in self.columns.iter_mut().enumerate() {
            if ix == col_ix {
                if col.sort.is_some() {
                    col.sort = Some(sort);
                }
            } else if col.sort.is_some() {
                col.sort = Some(ColumnSort::Default);
            }
        }
        self.sort = if sort == ColumnSort::Default {
            None
        } else {
            Some((column, sort))
        };
        self.rebuild_visible();
        cx.notify();
    }

    fn column_resized(&mut self, col_ix: usize, width: Pixels) {
        if let Some(slot) = self.col_widths.get_mut(col_ix) {
            *slot = width;
        }
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix == COL_SELECT {
            let (visible_count, visible_selected) = self.visible_selection_counts();
            let all_selected = visible_count > 0 && visible_selected == visible_count;
            let indeterminate = visible_selected > 0 && visible_selected < visible_count;
            let select_tooltip = if all_selected {
                "Deselect all"
            } else {
                "Select all"
            };
            let owner = self.owner.clone();
            return div()
                .id("cookie-select-all-cell")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .when(visible_count > 0, |el| el.cursor_pointer())
                .when(visible_count == 0, |el| el.cursor_default())
                .child(
                    Checkbox::new("select-all-response-cookies")
                        .indicator_color(palette::get(cx).foreground)
                        .with_size(Size::Small)
                        .when(visible_count > 0, |cb| cb.cursor_pointer())
                        .when(visible_count == 0, |cb| cb.cursor_default())
                        .checked(all_selected)
                        .indeterminate(indeterminate)
                        .disabled(visible_count == 0)
                        .tooltip(select_tooltip)
                        .accessibility_label(select_tooltip)
                        .on_change(move |_, _, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                this.toggle_all_visible(cx);
                            });
                        }),
                )
                .track_unfocused_cursor()
                .into_any_element();
        }

        div()
            .min_w_0()
            .flex_1()
            .truncate()
            .text_xs()
            .child(self.columns[col_ix].name.clone())
            .into_any_element()
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        div()
            .id(("response-cookie-row", row_ix))
            .text_sm()
            .when(row_ix + 1 == self.visible.len(), |row| row.border_b_0())
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(&id) = self.visible.get(row_ix) else {
            return div().into_any_element();
        };
        let cookie = &self.cookies[id];
        let subject = if cookie.name.is_empty() {
            "cookie"
        } else {
            cookie.name.as_str()
        };

        match col_ix {
            COL_SELECT => {
                let owner = self.owner.clone();
                let select_label = format!(
                    "{} {subject} cookie",
                    if cookie.selected {
                        "Deselect"
                    } else {
                        "Select"
                    }
                );
                div()
                    .id(("cookie-select-cell", id))
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(
                        Checkbox::new(("select-response-cookie", id))
                            .indicator_color(palette::get(cx).foreground)
                            .with_size(Size::Small)
                            .cursor_pointer()
                            .checked(cookie.selected)
                            .accessibility_label(select_label)
                            .on_change(move |checked, _, cx| {
                                let checked = *checked;
                                let _ = owner.update(cx, |this, cx| {
                                    this.set_cookie_selected(id, checked, cx);
                                });
                            }),
                    )
                    .track_unfocused_cursor()
                    .into_any_element()
            }
            COL_NAME => self.render_text_cell(
                CookieTextCell {
                    row_ix,
                    id,
                    col_ix,
                    text_prefix: "cookie-name",
                    button_prefix: "show-full-cookie-name",
                    cursor_prefix: "cookie-name-overflow-cursor",
                    order_offset: 0,
                    mono: false,
                    text: cookie.name.clone(),
                    selection: &cookie.name_selection,
                    modal_title: "Cookie name".into(),
                    accessibility_label: format!("Show full {subject} name"),
                },
                window,
                cx,
            ),
            COL_VALUE => {
                let value_title: SharedString = if cookie.name.is_empty() {
                    "Cookie value".into()
                } else {
                    cookie.name.clone()
                };
                self.render_text_cell(
                    CookieTextCell {
                        row_ix,
                        id,
                        col_ix,
                        text_prefix: "cookie-value",
                        button_prefix: "show-full-cookie-value",
                        cursor_prefix: "cookie-value-overflow-cursor",
                        order_offset: 1,
                        mono: true,
                        text: cookie.value.clone(),
                        selection: &cookie.value_selection,
                        modal_title: value_title,
                        accessibility_label: format!("Show full {subject} value"),
                    },
                    window,
                    cx,
                )
            }
            COL_DOMAIN => self.render_text_cell(
                CookieTextCell {
                    row_ix,
                    id,
                    col_ix,
                    text_prefix: "cookie-domain",
                    button_prefix: "show-full-cookie-domain",
                    cursor_prefix: "cookie-domain-overflow-cursor",
                    order_offset: 2,
                    mono: true,
                    text: cookie.domain.clone(),
                    selection: &cookie.domain_selection,
                    modal_title: Self::field_title(cookie, "Cookie domain", "Domain"),
                    accessibility_label: format!("Show full {subject} domain"),
                },
                window,
                cx,
            ),
            COL_PATH => self.render_text_cell(
                CookieTextCell {
                    row_ix,
                    id,
                    col_ix,
                    text_prefix: "cookie-path",
                    button_prefix: "show-full-cookie-path",
                    cursor_prefix: "cookie-path-overflow-cursor",
                    order_offset: 3,
                    mono: true,
                    text: cookie.path.clone(),
                    selection: &cookie.path_selection,
                    modal_title: Self::field_title(cookie, "Cookie path", "Path"),
                    accessibility_label: format!("Show full {subject} path"),
                },
                window,
                cx,
            ),
            COL_HTTP_ONLY => {
                Self::flag_cell(id, "cookie-httponly-cell", "HttpOnly", cookie.http_only, cx)
            }
            COL_SECURE => {
                Self::flag_cell(id, "cookie-secure-cell", "Secure", cookie.secure, cx)
            }
            _ => div().into_any_element(),
        }
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .px_3()
            .flex()
            .items_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(if self.cookies.is_empty() {
                "No response cookies"
            } else {
                "No matching cookies"
            })
    }
}

pub(super) struct ResponseCookies {
    table: Entity<TableState<CookieTableDelegate>>,
    query_input: Entity<InputState>,
    focus: FocusHandle,
    modal_focus: FocusHandle,
    modal_value: Option<(SharedString, SharedString)>,
    previous_focus: Option<FocusHandle>,
    inactive_selection_scope: TextSelectionScopeId,
    _query_subscription: Subscription,
}

impl ResponseCookies {
    pub(super) fn new(
        headers: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let mut delegate = CookieTableDelegate::new(focus.clone(), cx.weak_entity());
        delegate.set_headers(headers, cx);
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .row_selectable(false)
                .col_selectable(false)
                .cell_selectable(false)
                .col_movable(false)
                .col_resizable(true)
                .fit_width(true)
                .sortable(true)
        });
        let query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search response cookies"));
        let query_subscription =
            cx.subscribe_in(&query_input, window, |this, input, event, window, cx| {
                if let InputEvent::Change = event {
                    TextSelection::clear(window, cx);
                    let query = input.read(cx).value();
                    this.table.update(cx, |table, cx| {
                        table.delegate_mut().set_query(&query);
                        cx.notify();
                    });
                    cx.notify();
                }
            });
        Self {
            table,
            query_input,
            focus,
            modal_focus: cx.focus_handle(),
            modal_value: None,
            previous_focus: None,
            inactive_selection_scope: TextSelectionScopeId::new(),
            _query_subscription: query_subscription,
        }
    }

    pub(super) fn set_headers(
        &mut self,
        headers: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_value(window, cx);
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_headers(headers, cx);
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn selected_text(&self, window: &mut Window, cx: &mut App) -> String {
        let query_focused = self.query_input.read(cx).focus_handle(cx).is_focused(window);
        if (!query_focused && self.focus.contains_focused(window, cx))
            || self.modal_focus.contains_focused(window, cx)
        {
            TextSelection::selected_text(window, cx)
        } else {
            String::new()
        }
    }

    pub(super) fn has_modal_open(&self) -> bool {
        self.modal_value.is_some()
    }

    fn set_cookie_selected(&mut self, id: usize, selected: bool, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().set_selected(id, selected);
            cx.notify();
        });
        cx.notify();
    }

    fn toggle_all_visible(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().toggle_all_visible();
            cx.notify();
        });
        cx.notify();
    }

    fn copy_selected_json(&mut self, cx: &mut Context<Self>) {
        if let Some(json) = self.table.read(cx).delegate().selected_cookies_json() {
            cx.write_to_clipboard(ClipboardItem::new_string(json));
        }
    }

    fn open_value(
        &mut self,
        name: SharedString,
        value: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        TextSelection::clear(window, cx);
        self.previous_focus = window.focused(cx);
        self.modal_value = Some((name, value));
        self.modal_focus.focus(window, cx);
        cx.notify();
    }

    fn close_value(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        TextSelection::clear(window, cx);
        if self.modal_value.take().is_some() {
            if let Some(previous) = self.previous_focus.take() {
                previous.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn value_dialog(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (name, value) = self.modal_value.as_ref()?;
        let viewport = window.viewport_size();
        let dialog = div()
            .id("cookie-value-dialog")
            .role(Role::Dialog)
            .aria_label(format!("{name} cookie value"))
            .key_context(CONTEXT)
            .capture_action(|_: &Copy, window, cx| copy_selection(window, cx))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.close_value(window, cx);
                }
            }))
            .w(rems(36.0))
            .max_w(viewport.width * 0.9)
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .child(
                        div()
                            .id("close-cookie-value-cursor")
                            .cursor_pointer()
                            .child(
                                action_button("close-cookie-value", cx)
                                    .with_size(Size::Small)
                                    .accessibility_label("Close cookie value")
                                    .icon(small_icon(CLOSE_ICON, cx.theme().popover_foreground))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_value(window, cx)
                                    })),
                            )
                            .track_unfocused_cursor(),
                    ),
            )
            .child(
                div()
                    .id("cookie-value-scroll")
                    .w_full()
                    .max_h(viewport.height * 0.65)
                    .overflow_y_scroll()
                    .cursor(CursorStyle::IBeam)
                    .whitespace_normal()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(rems(VALUE_FONT_SIZE_REMS))
                    .child(
                        SelectableText::new("full-cookie-value-text", value.clone())
                            .selection_color(cx.theme().selection),
                    )
                    .track_unfocused_cursor(),
            )
            .focus_trap("cookie-value-focus-trap", &self.modal_focus);
        Some(modal_overlay("cookie-value-backdrop", dialog, window, cx))
    }

    fn toolbar_icon_button(
        &self,
        id: &'static str,
        cursor_id: &'static str,
        icon: &'static [u8],
        tooltip: impl Into<SharedString>,
        enabled: bool,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tooltip: SharedString = tooltip.into();
        div()
            .id(cursor_id)
            .when(enabled, |el| el.cursor_pointer())
            .when(!enabled, |el| el.cursor_default())
            .child(
                action_button(id, cx)
                    .with_size(Size::Small)
                    .custom(toolbar_button_style(cx))
                    .disabled(!enabled)
                    .when(!enabled, |button| button.cursor_default())
                    .icon(Icon::default().data(icon))
                    .tooltip(tooltip.clone())
                    .accessibility_label(tooltip)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_click(this, window, cx);
                    })),
            )
            .track_unfocused_cursor()
            .into_any_element()
    }
}

impl Render for ResponseCookies {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dialog = self.value_dialog(window, cx);
        // Keep the background visible while excluding its text from modal selections.
        let list_scope = if dialog.is_some() {
            self.inactive_selection_scope
        } else {
            TextSelectionScopeId::default()
        };
        let query_empty = self.query_input.read(cx).value().is_empty();
        let query_focus = self.query_input.read(cx).focus_handle(cx);
        let (can_copy, visible_rows) = {
            let delegate = self.table.read(cx).delegate();
            (delegate.selected_count() > 0, delegate.visible_count())
        };
        let table_size = Size::Small;
        let row_height = table_size.table_row_height();
        let table_body_height = if visible_rows == 0 {
            (window.rem_size() * 2.75).max(px(44.0))
        } else {
            row_height * visible_rows as f32
        };
        // Header row + body rows (or empty state) + top/bottom 1px outer borders.
        let table_max_height = row_height + table_body_height + px(2.0);
        let toolbar_bg = palette::get(cx).toolbar;

        div()
            .id("response-cookies")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .max_w(rems(DETAIL_PANE_MAX_WIDTH_REMS * 1.5))
            .mx_auto()
            .min_h_0()
            .font_family(cx.theme().font_family.clone())
            .capture_action({
                let focus = self.focus.clone();
                let query_focus = query_focus.clone();
                move |_: &Copy, window, cx| {
                    if !query_focus.is_focused(window) && focus.contains_focused(window, cx) {
                        copy_selection(window, cx);
                    }
                }
            })
            .child(
                div()
                    .px_3()
                    .pt(rems(0.5))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        Input::new(&self.query_input)
                            .with_size(Size::Small)
                            .suffix(
                                div()
                                    .id("clear-response-cookie-search-cursor")
                                    .when(!query_empty, |el| el.cursor_pointer())
                                    .when(query_empty, |el| el.cursor_default())
                                    .child(
                                        field_button("clear-response-cookie-search", cx)
                                            .with_size(Size::Small)
                                            .when(query_empty, |button| button.cursor_default())
                                            .disabled(query_empty)
                                            .accessibility_label("Clear cookie search")
                                            .child(field_button_icon(
                                                CLOSE_ICON,
                                                rems(0.875),
                                                cx.theme().foreground,
                                                !query_empty,
                                                cx,
                                            ))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.query_input.update(cx, |input, cx| {
                                                    input.clean(window, cx);
                                                    input.focus(window, cx);
                                                });
                                            })),
                                    )
                                    .track_unfocused_cursor(),
                            )
                            .appearance(false)
                            .p_0(),
                    ),
            )
            .child(
                Toolbar::new("response-cookies-toolbar")
                    .h_auto()
                    .min_h_8()
                    .flex_wrap()
                    .bg(toolbar_bg)
                    .content(self.toolbar_icon_button(
                        "copy-response-cookies-json",
                        "copy-response-cookies-cursor",
                        COPY_ICON,
                        "Copy",
                        can_copy,
                        |this, _, cx| this.copy_selected_json(cx),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .max_h(table_max_height)
                    .child(
                        DataTable::new(&self.table)
                            .with_size(table_size)
                            .bordered(true)
                            .stripe(false),
                    )
                    .text_selection_scope(list_scope),
            )
            .children(dialog)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::table::ColumnSort;

    use super::{
        ParsedCookie, SortColumn, SortKey, format_cookies_json, parse_response_cookies,
        parse_set_cookie, sort_indices_with,
    };

    fn parsed_sort_key(id: usize, cookie: &ParsedCookie) -> SortKey<'_> {
        SortKey {
            id,
            name: &cookie.name,
            value: &cookie.value,
            domain: &cookie.domain,
            path: &cookie.path,
            http_only: cookie.http_only,
            secure: cookie.secure,
        }
    }

    #[test]
    fn parses_all_cookie_attributes_case_insensitively() {
        assert_eq!(
            parse_set_cookie(
                " session_id = abc== ; Domain=.Example.COM ; Path=/v1/api ; HttpOnly ; secure ; SameSite=Lax ; Expires=Wed, 21 Oct 2015 07:28:00 GMT "
            ),
            Some(ParsedCookie {
                name: "session_id".into(),
                value: "abc==".into(),
                domain: ".Example.COM".into(),
                path: "/v1/api".into(),
                http_only: true,
                secure: true,
            })
        );
    }

    #[test]
    fn handles_empty_values_missing_attributes_and_duplicate_attrs() {
        assert_eq!(parse_set_cookie("   "), None);
        assert_eq!(parse_set_cookie("; Secure; HttpOnly"), None);
        assert_eq!(
            parse_set_cookie("deleted=; Max-Age=0; path=/first; Path=/last; Domain="),
            Some(ParsedCookie {
                name: "deleted".into(),
                value: String::new(),
                domain: String::new(),
                path: "/last".into(),
                http_only: false,
                secure: false,
            })
        );
        assert_eq!(
            parse_set_cookie("opaque-value; Secure"),
            Some(ParsedCookie {
                name: String::new(),
                value: "opaque-value".into(),
                domain: String::new(),
                path: String::new(),
                http_only: false,
                secure: true,
            })
        );
    }

    #[test]
    fn extracts_multiple_set_cookie_headers_preserving_order() {
        let headers = vec![
            ("Content-Type".into(), "application/json".into()),
            ("set-cookie".into(), "a=1; Path=/".into()),
            ("Cache-Control".into(), "no-store".into()),
            (
                "Set-Cookie".into(),
                "a=2; Domain=api.example.com; Path=/admin; HttpOnly".into(),
            ),
            ("  SET-COOKIE ".into(), "b=\"quoted\"; Secure".into()),
        ];
        assert_eq!(
            parse_response_cookies(&headers),
            vec![
                ParsedCookie {
                    name: "a".into(),
                    value: "1".into(),
                    domain: String::new(),
                    path: "/".into(),
                    http_only: false,
                    secure: false,
                },
                ParsedCookie {
                    name: "a".into(),
                    value: "2".into(),
                    domain: "api.example.com".into(),
                    path: "/admin".into(),
                    http_only: true,
                    secure: false,
                },
                ParsedCookie {
                    name: "b".into(),
                    value: "\"quoted\"".into(),
                    domain: String::new(),
                    path: String::new(),
                    http_only: false,
                    secure: true,
                },
            ]
        );
    }

    #[test]
    fn formats_selected_cookies_as_ordered_json_object() {
        assert_eq!(format_cookies_json([]), "{}");
        assert_eq!(
            format_cookies_json([
                ("first", "one"),
                ("quoted", "a\"b\\c\nd"),
                ("first", "updated"),
                ("second", "2"),
            ]),
            "{\n  \"first\": \"updated\",\n  \"quoted\": \"a\\\"b\\\\c\\nd\",\n  \"second\": \"2\"\n}"
        );
    }

    #[test]
    fn sorts_cookies_by_text_boolean_and_tie_breakers() {
        let cookies = vec![
            ParsedCookie {
                name: "zeta".into(),
                value: "1".into(),
                domain: "b.example.com".into(),
                path: "/b".into(),
                http_only: false,
                secure: true,
            },
            ParsedCookie {
                name: "Alpha".into(),
                value: "2".into(),
                domain: "a.example.com".into(),
                path: "/a".into(),
                http_only: true,
                secure: false,
            },
            ParsedCookie {
                name: "beta".into(),
                value: "3".into(),
                domain: "a.example.com".into(),
                path: "/a".into(),
                http_only: false,
                secure: false,
            },
            ParsedCookie {
                name: "alpha".into(),
                value: "4".into(),
                domain: "c.example.com".into(),
                path: "/c".into(),
                http_only: true,
                secure: true,
            },
        ];

        let mut asc = vec![0, 1, 2, 3];
        sort_indices_with(
            &cookies,
            &mut asc,
            SortColumn::Name,
            ColumnSort::Ascending,
            parsed_sort_key,
        );
        assert_eq!(asc, vec![1, 3, 2, 0]);

        let mut desc = vec![0, 1, 2, 3];
        sort_indices_with(
            &cookies,
            &mut desc,
            SortColumn::Domain,
            ColumnSort::Descending,
            parsed_sort_key,
        );
        assert_eq!(desc, vec![3, 0, 1, 2]);

        let mut by_http_only = vec![0, 1, 2, 3];
        sort_indices_with(
            &cookies,
            &mut by_http_only,
            SortColumn::HttpOnly,
            ColumnSort::Descending,
            parsed_sort_key,
        );
        assert_eq!(by_http_only, vec![1, 3, 2, 0]);

        let mut default_order = vec![2, 0, 3, 1];
        sort_indices_with(
            &cookies,
            &mut default_order,
            SortColumn::Secure,
            ColumnSort::Default,
            parsed_sort_key,
        );
        assert_eq!(default_order, vec![0, 1, 2, 3]);
    }
}
