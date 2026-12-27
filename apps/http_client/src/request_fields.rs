use std::{cell::Cell, rc::Rc};

use gpui_kit::base::{
    UnfocusedCursorExt as _,
    input::{InputEvent, Paste},
};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Size, checkbox::Checkbox, input::InputState,
    menu::DropdownMenu as _, popover::Popover, scroll::ScrollableElement as _,
};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, CursorStyle, Div, Entity, EntityId,
    FocusHandle, Focusable as _, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, accesskit::Role, div,
    prelude::FluentBuilder as _, rems,
};
use serde::{
    Deserialize,
    de::{self, MapAccess, Visitor},
};

use crate::{
    buttons::{
        action_button, checked_menu_item, field_button, field_button_icon, field_input,
        inheritance_button, inherited_icon, reset_icon, small_icon,
    },
    header_picker::HeaderPicker,
    palette,
    query::{decode_pair, encode_pair, split_url, with_query},
    request_defaults::{DefaultHeader, DefaultHeaderId, RequestDefaults, parse_header_line},
};

const DRAG_ICON: &[u8] = include_bytes!("../../../assets/icons/drag.svg");
const DELETE_ICON: &[u8] = include_bytes!("../../../assets/icons/delete.svg");
const ADD_ICON: &[u8] = include_bytes!("../../../assets/icons/create-column.svg");
const CHEVRON_ICON: &[u8] = include_bytes!("../../../assets/icons/chevron-down.svg");

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowInheritance {
    None,
    Inherited(DefaultHeaderId),
    Overridden(DefaultHeaderId),
}

impl RowInheritance {
    fn default_id(self) -> Option<DefaultHeaderId> {
        match self {
            Self::None => None,
            Self::Inherited(id) | Self::Overridden(id) => Some(id),
        }
    }

    fn as_drag_badge(self) -> Option<bool> {
        match self {
            Self::None => None,
            Self::Inherited(_) => Some(true),
            Self::Overridden(_) => Some(false),
        }
    }
}

struct HeaderDefaultsState {
    defaults: Vec<DefaultHeader>,
    dismissed: Vec<DefaultHeaderId>,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

#[derive(Deserialize, serde::Serialize)]
pub(super) struct SavedHeaders {
    rows: Vec<SavedHeader>,
    dismissed: Vec<usize>,
}

#[derive(Deserialize, serde::Serialize)]
struct SavedHeader {
    name: String,
    value: String,
    default_index: Option<usize>,
    inherited: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    enabled: bool,
}

#[derive(Deserialize, serde::Serialize)]
pub(super) struct SavedField {
    key: String,
    value: String,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    has_value: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    enabled: bool,
}

struct ParamRow {
    id: usize,
    default_id: Option<DefaultHeaderId>,
    enabled: bool,
    key: Entity<InputState>,
    value: Entity<InputState>,
    has_value: bool,
    editing_header: bool,
    inheritance: RowInheritance,
    original: Option<String>,
    _subscriptions: [Subscription; 2],
}

enum FieldMode {
    Query {
        url: Entity<InputState>,
        last_query: Option<String>,
    },
    Headers {
        assigns_default_ids: bool,
        defaults: Option<HeaderDefaultsState>,
    },
    Cookies {
        headers: Entity<RequestFields>,
        last_cookie_header: Option<String>,
    },
    UrlEncoded,
    MultiPart,
}

pub(super) struct RequestFields {
    mode: FieldMode,
    rows: Vec<ParamRow>,
    next_id: usize,
    row_width: Rc<Cell<Pixels>>,
    dragged_row: Rc<Cell<Option<usize>>>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    paste_epoch: u64,
    _source_subscription: Option<Subscription>,
}

impl RequestFields {
    pub(super) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    fn is_query(&self) -> bool {
        matches!(self.mode, FieldMode::Query { .. })
    }

    fn is_headers(&self) -> bool {
        matches!(self.mode, FieldMode::Headers { .. })
    }

    fn is_cookies(&self) -> bool {
        matches!(self.mode, FieldMode::Cookies { .. })
    }

    fn is_form(&self) -> bool {
        matches!(self.mode, FieldMode::UrlEncoded | FieldMode::MultiPart)
    }

    fn has_checkbox(&self) -> bool {
        !matches!(
            self.mode,
            FieldMode::Headers {
                assigns_default_ids: true,
                ..
            }
        )
    }

    fn defaults(&self) -> Option<&HeaderDefaultsState> {
        match &self.mode {
            FieldMode::Headers { defaults, .. } => defaults.as_ref(),
            FieldMode::Query { .. }
            | FieldMode::Cookies { .. }
            | FieldMode::UrlEncoded
            | FieldMode::MultiPart => None,
        }
    }

    fn defaults_mut(&mut self) -> Option<&mut HeaderDefaultsState> {
        match &mut self.mode {
            FieldMode::Headers { defaults, .. } => defaults.as_mut(),
            FieldMode::Query { .. }
            | FieldMode::Cookies { .. }
            | FieldMode::UrlEncoded
            | FieldMode::MultiPart => None,
        }
    }

    pub(super) fn query(
        url: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe_in(&url, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.sync_from_url(window, cx);
            }
        });
        let mut params = Self::new(
            FieldMode::Query {
                url,
                last_query: None,
            },
            Some(subscription),
            cx,
        );
        params.sync_from_url(window, cx);
        params.ensure_empty_row(window, cx);
        params
    }

    pub(super) fn restore_query(
        url: Entity<InputState>,
        saved: Vec<SavedField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe_in(&url, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.sync_from_url(window, cx);
            }
        });
        let url_value = url.read(cx).value();
        let last_query = split_url(&url_value).1.map(str::to_owned);
        let mut params = Self::new(
            FieldMode::Query { url, last_query },
            Some(subscription),
            cx,
        );
        for field in saved {
            let value = field.has_value.then_some(field.value);
            let original = encode_pair(&field.key, value.as_deref(), None);
            let mut row = params.create_row(
                None,
                field.key,
                value,
                original,
                RowInheritance::None,
                window,
                cx,
            );
            row.enabled = field.enabled;
            params.rows.push(row);
        }
        params.ensure_empty_row(window, cx);
        params
    }

    pub(super) fn cookies(
        headers: Entity<RequestFields>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe_in(&headers, window, |this, _, window, cx| {
            this.sync_from_headers(window, cx);
        });
        let mut cookies = Self::new(
            FieldMode::Cookies {
                headers,
                last_cookie_header: None,
            },
            Some(subscription),
            cx,
        );
        cookies.sync_from_headers(window, cx);
        cookies.ensure_empty_row(window, cx);
        cookies
    }

    pub(super) fn restore_cookies(
        headers: Entity<RequestFields>,
        saved: Vec<SavedField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe_in(&headers, window, |this, _, window, cx| {
            this.sync_from_headers(window, cx);
        });
        let last_cookie_header = headers.read(cx).cookie_header(cx);
        let mut cookies = Self::new(
            FieldMode::Cookies {
                headers,
                last_cookie_header,
            },
            Some(subscription),
            cx,
        );
        for field in saved {
            let mut row = cookies.new_cookie_row(&field.key, &field.value, window, cx);
            row.enabled = field.enabled;
            cookies.rows.push(row);
        }
        cookies.ensure_empty_row(window, cx);
        cookies
    }

    pub(super) fn url_encoded(
        text: &str,
        saved: Vec<SavedField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::form_fields(FieldMode::UrlEncoded, text, saved, window, cx)
    }

    pub(super) fn multipart(
        text: &str,
        saved: Vec<SavedField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::form_fields(FieldMode::MultiPart, text, saved, window, cx)
    }

    fn form_fields(
        mode: FieldMode,
        text: &str,
        saved: Vec<SavedField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut fields = Self::new(mode, None, cx);
        if saved.is_empty() {
            fields.append_form_lines(text, window, cx);
        } else {
            for field in saved {
                let mut row = fields.create_row(
                    None,
                    field.key,
                    Some(field.value),
                    None,
                    RowInheritance::None,
                    window,
                    cx,
                );
                row.enabled = field.enabled;
                fields.rows.push(row);
            }
        }
        fields.ensure_empty_row(window, cx);
        fields
    }

    fn append_form_lines(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        for (key, value) in parse_form_lines(text) {
            let row = self.create_row(None, key, Some(value), None, RowInheritance::None, window, cx);
            self.rows.push(row);
        }
    }

    pub(super) fn set_form_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_form() {
            return;
        }
        self.rows.clear();
        self.append_form_lines(text, window, cx);
        self.ensure_empty_row(window, cx);
        cx.notify();
    }

    pub(super) fn form_text(&self, cx: &App) -> String {
        self.rows
            .iter()
            .filter(|row| row.enabled)
            .filter_map(|row| {
                let key = row.key.read(cx).value();
                let key = key.trim();
                if key.is_empty() {
                    return None;
                }
                let value = row.value.read(cx).value();
                let clean = |text: &str| {
                    text.chars()
                        .filter(|&ch| !matches!(ch, '\r' | '\n'))
                        .collect::<String>()
                };
                Some(format!("{}={}", clean(key), clean(&value)))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn save_fields_if_disabled(&self, cx: &App) -> Vec<SavedField> {
        if self.rows.iter().all(|row| row.enabled) {
            return Vec::new();
        }
        self.rows
            .iter()
            .filter_map(|row| {
                let key = row.key.read(cx).value().to_string();
                let value = row.value.read(cx).value().to_string();
                (!key.is_empty() || !value.is_empty() || !row.enabled).then_some(SavedField {
                    key,
                    value,
                    has_value: row.has_value,
                    enabled: row.enabled,
                })
            })
            .collect()
    }

    pub(super) fn default_headers(
        headers: &[DefaultHeader],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut fields = Self::new(
            FieldMode::Headers {
                assigns_default_ids: true,
                defaults: None,
            },
            None,
            cx,
        );
        for header in headers {
            let row = fields.create_row(
                Some(header.id),
                header.name.clone(),
                Some(header.value.clone()),
                None,
                RowInheritance::None,
                window,
                cx,
            );
            fields.rows.push(row);
        }
        fields.ensure_empty_row(window, cx);
        fields
    }

    pub(super) fn default_headers_snapshot(
        &self,
        cx: &App,
    ) -> (String, Vec<DefaultHeader>, Vec<DefaultHeaderId>) {
        let mut lines = Vec::new();
        let mut headers = Vec::new();
        let mut live_ids = Vec::new();
        for row in &self.rows {
            let Some(id) = row.default_id else {
                continue;
            };
            live_ids.push(id);
            let key = row.key.read(cx).value();
            let key = key.trim();
            if !key.is_empty() {
                let value = row.value.read(cx).value();
                let value = value.trim();
                lines.push(format!("{key}: {value}"));
                headers.push(DefaultHeader {
                    id,
                    name: key.to_owned(),
                    value: value.to_owned(),
                });
            }
        }
        (lines.join("\n"), headers, live_ids)
    }

    pub(super) fn request_headers(
        defaults: &RequestDefaults,
        overrides: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build_request_headers(defaults, overrides, false, window, cx)
    }

    pub(super) fn restored_headers(
        defaults: &RequestDefaults,
        headers: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build_request_headers(defaults, headers, true, window, cx)
    }

    pub(super) fn save_headers(&self, cx: &App) -> SavedHeaders {
        let state = self.defaults().expect("Request header defaults");
        let default_index = |id| state.defaults.iter().position(|entry| entry.id == id);
        let rows = self
            .rows
            .iter()
            .filter_map(|row| {
                let name = row.key.read(cx).value().to_string();
                let value = row.value.read(cx).value().to_string();
                let default_index = row.inheritance.default_id().and_then(default_index);
                (!name.is_empty() || !value.is_empty() || default_index.is_some() || !row.enabled)
                    .then_some(SavedHeader {
                        name,
                        value,
                        default_index,
                        inherited: matches!(row.inheritance, RowInheritance::Inherited(_)),
                        enabled: row.enabled,
                    })
            })
            .collect();
        SavedHeaders {
            rows,
            dismissed: state
                .dismissed
                .iter()
                .copied()
                .filter_map(default_index)
                .collect(),
        }
    }

    pub(super) fn restore_headers(
        defaults: &RequestDefaults,
        saved: SavedHeaders,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let defaults = defaults.default_headers();
        let mut fields = Self::new(
            FieldMode::Headers {
                assigns_default_ids: false,
                defaults: Some(HeaderDefaultsState {
                    defaults: defaults.to_vec(),
                    dismissed: saved
                        .dismissed
                        .into_iter()
                        .filter_map(|index| defaults.get(index).map(|header| header.id))
                        .collect(),
                }),
            },
            None,
            cx,
        );
        for header in saved.rows {
            let default = header
                .default_index
                .and_then(|index| defaults.get(index))
                .filter(|default| default.name.eq_ignore_ascii_case(&header.name));
            let inheritance = match (default, header.inherited) {
                (Some(default), true) => RowInheritance::Inherited(default.id),
                (Some(default), false) => RowInheritance::Overridden(default.id),
                (None, _) => RowInheritance::None,
            };
            let mut row = fields.new_header_row(&header.name, &header.value, inheritance, window, cx);
            row.enabled = header.enabled;
            fields.rows.push(row);
        }
        fields.ensure_empty_row(window, cx);
        fields
    }

    fn build_request_headers(
        defaults: &RequestDefaults,
        overrides: &str,
        restoring: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let default_headers = defaults.default_headers();
        let mut used_defaults = vec![false; default_headers.len()];
        let override_rows: Vec<_> = overrides
            .lines()
            .filter_map(parse_header_line)
            .map(|(name, value)| {
                let matched = default_headers
                    .iter()
                    .enumerate()
                    .find(|(index, entry)| {
                        !used_defaults[*index] && entry.name.eq_ignore_ascii_case(name)
                    })
                    .map(|(index, entry)| {
                        used_defaults[index] = true;
                        entry.id
                    });
                let inheritance = matched.map_or(RowInheritance::None, RowInheritance::Overridden);
                (name, value, inheritance)
            })
            .collect();

        let mut fields = Self::new(
            FieldMode::Headers {
                assigns_default_ids: false,
                defaults: Some(HeaderDefaultsState {
                    defaults: default_headers.to_vec(),
                    dismissed: if restoring {
                        default_headers
                            .iter()
                            .enumerate()
                            .filter_map(|(index, header)| {
                                (!used_defaults[index]).then_some(header.id)
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },
                }),
            },
            None,
            cx,
        );
        for (index, default) in default_headers.iter().enumerate() {
            if !restoring && !used_defaults[index] {
                let row = fields.new_header_row(
                    &default.name,
                    &default.value,
                    RowInheritance::Inherited(default.id),
                    window,
                    cx,
                );
                fields.rows.push(row);
            }
        }
        for (name, value, inheritance) in override_rows {
            let row = fields.new_header_row(name, value, inheritance, window, cx);
            fields.rows.push(row);
        }
        fields.ensure_empty_row(window, cx);
        fields
    }

    pub(super) fn sync_defaults(
        &mut self,
        defaults: &RequestDefaults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.defaults().is_none() {
            return;
        }
        let next_defaults = defaults.default_headers();
        let mut first_removed_index = None;
        let mut index = 0;
        while index < self.rows.len() {
            match self.rows[index].inheritance {
                RowInheritance::Inherited(id) => {
                    if let Some(default) = next_defaults.iter().find(|entry| entry.id == id) {
                        let row = &mut self.rows[index];
                        row.editing_header = false;
                        update_field(&row.key, default.name.clone(), window, cx);
                        update_field(&row.value, default.value.clone(), window, cx);
                        index += 1;
                    } else if defaults.is_header_id_live(id) {
                        let row = &mut self.rows[index];
                        row.editing_header = false;
                        update_field(&row.key, String::new(), window, cx);
                        index += 1;
                    } else {
                        first_removed_index.get_or_insert(index);
                        self.rows.remove(index);
                    }
                }
                RowInheritance::Overridden(id) => {
                    if !defaults.is_header_id_live(id) {
                        self.rows[index].inheritance = RowInheritance::None;
                    }
                    index += 1;
                }
                RowInheritance::None => {
                    index += 1;
                }
            }
        }

        if let Some(state) = self.defaults_mut() {
            state.dismissed.retain(|id| defaults.is_header_id_live(*id));
        }

        let mut insert_at = first_removed_index.map(|idx| idx.min(self.rows.len()));
        for default in next_defaults {
            let already_linked = self
                .rows
                .iter()
                .any(|row| row.inheritance.default_id() == Some(default.id));
            if already_linked {
                continue;
            }
            let dismissed = self
                .defaults()
                .is_some_and(|state| state.dismissed.contains(&default.id));
            if dismissed {
                continue;
            }
            if let Some(custom_row) = self.rows.iter_mut().find(|row| {
                row.inheritance == RowInheritance::None
                    && row
                        .key
                        .read(cx)
                        .value()
                        .trim()
                        .eq_ignore_ascii_case(&default.name)
            }) {
                custom_row.inheritance = RowInheritance::Overridden(default.id);
                continue;
            }
            if self.rows.len() == 1
                && self.rows[0].enabled
                && self.rows[0].inheritance == RowInheritance::None
                && self.rows[0].key.read(cx).value().is_empty()
                && self.rows[0].value.read(cx).value().is_empty()
            {
                self.rows.clear();
                insert_at = Some(0);
            }
            let row = self.new_header_row(
                &default.name,
                &default.value,
                RowInheritance::Inherited(default.id),
                window,
                cx,
            );
            if let Some(pos) = &mut insert_at {
                let idx = (*pos).min(self.rows.len());
                self.rows.insert(idx, row);
                *pos = idx + 1;
            } else {
                self.rows.push(row);
            }
        }

        let inherited_indices: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                matches!(row.inheritance, RowInheritance::Inherited(_)).then_some(index)
            })
            .collect();
        if inherited_indices.len() > 1 {
            let mut order: Vec<usize> = (0..inherited_indices.len()).collect();
            order.sort_by_key(|&slot| {
                let RowInheritance::Inherited(id) = self.rows[inherited_indices[slot]].inheritance
                else {
                    return usize::MAX;
                };
                next_defaults
                    .iter()
                    .position(|entry| entry.id == id)
                    .unwrap_or(usize::MAX)
            });
            if order
                .iter()
                .enumerate()
                .any(|(slot, &target)| slot != target)
            {
                let mut extracted: Vec<Option<ParamRow>> = inherited_indices
                    .iter()
                    .rev()
                    .map(|&idx| Some(self.rows.remove(idx)))
                    .collect();
                extracted.reverse();
                for (&slot_idx, &source_slot) in inherited_indices.iter().zip(&order) {
                    let row = extracted[source_slot]
                        .take()
                        .expect("extracted inherited row");
                    self.rows.insert(slot_idx, row);
                }
            }
        }

        if let Some(state) = self.defaults_mut() {
            state.defaults = next_defaults.to_vec();
        }
        self.ensure_empty_row(window, cx);
        cx.notify();
    }

    pub(super) fn header_text(&self, cx: &App) -> String {
        self.rows
            .iter()
            .filter(|row| row.enabled)
            .filter_map(|row| {
                let key = row.key.read(cx).value();
                let key = key.trim();
                (!key.is_empty()).then(|| format!("{key}: {}", row.value.read(cx).value()))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn cookie_header(&self, cx: &App) -> Option<String> {
        let mut combined = String::new();
        for row in &self.rows {
            if !row.enabled
                || !row
                    .key
                    .read(cx)
                    .value()
                    .trim()
                    .eq_ignore_ascii_case("Cookie")
            {
                continue;
            }
            let value = row.value.read(cx).value();
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if !combined.is_empty() {
                combined.push_str("; ");
            }
            combined.push_str(value);
        }
        (!combined.is_empty()).then_some(combined)
    }

    pub(super) fn set_content_type(
        &mut self,
        content_type: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_named_header("Content-Type", content_type, window, cx);
    }

    pub(super) fn set_cookie_header(
        &mut self,
        value: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_named_header("Cookie", value, window, cx);
    }

    fn set_named_header(
        &mut self,
        header_name: &str,
        value: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut existing = None;
        let mut removed_ids = Vec::new();
        self.rows.retain(|row| {
            let name = row.key.read(cx).value();
            if !name.trim().eq_ignore_ascii_case(header_name) {
                return true;
            }
            if value.is_none() || existing.is_some() {
                if let Some(id) = row.inheritance.default_id() {
                    removed_ids.push(id);
                }
                return false;
            }
            existing = Some(row.id);
            true
        });
        for id in removed_ids {
            self.record_dismissed_default(id);
        }
        if let Some(value) = value {
            if let Some(existing_id) = existing {
                if let Some(row) = self.rows.iter_mut().find(|row| row.id == existing_id) {
                    row.enabled = true;
                    if let RowInheritance::Inherited(id) = row.inheritance {
                        row.inheritance = RowInheritance::Overridden(id);
                    }
                    update_field(&row.value, value.to_owned(), window, cx);
                }
            } else {
                let unlinked_default_id = self.defaults().and_then(|state| {
                    state
                        .defaults
                        .iter()
                        .find(|entry| {
                            entry.name.eq_ignore_ascii_case(header_name)
                                && !self
                                    .rows
                                    .iter()
                                    .any(|row| row.inheritance.default_id() == Some(entry.id))
                        })
                        .map(|entry| entry.id)
                });
                let inheritance =
                    unlinked_default_id.map_or(RowInheritance::None, RowInheritance::Overridden);
                if let Some(row) = self.rows.iter_mut().find(|row| {
                    row.enabled
                        && row.inheritance == RowInheritance::None
                        && row.key.read(cx).value().is_empty()
                        && row.value.read(cx).value().is_empty()
                }) {
                    row.editing_header = false;
                    row.inheritance = inheritance;
                    update_field(&row.key, header_name.to_owned(), window, cx);
                    update_field(&row.value, value.to_owned(), window, cx);
                } else {
                    let row = self.new_header_row(header_name, value, inheritance, window, cx);
                    self.rows.push(row);
                }
                if let (Some(id), Some(state)) = (unlinked_default_id, self.defaults_mut()) {
                    state.dismissed.retain(|dismissed| *dismissed != id);
                }
            }
        }
        self.ensure_empty_row(window, cx);
        cx.notify();
    }

    fn new(
        mode: FieldMode,
        source_subscription: Option<Subscription>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            mode,
            rows: Vec::new(),
            next_id: 0,
            row_width: Rc::default(),
            dragged_row: Rc::default(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            paste_epoch: 0,
            _source_subscription: source_subscription,
        }
    }

    fn new_cookie_row(
        &mut self,
        name: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ParamRow {
        self.create_row(
            None,
            name.to_owned(),
            Some(value.to_owned()),
            None,
            RowInheritance::None,
            window,
            cx,
        )
    }

    fn new_header_row(
        &mut self,
        name: &str,
        value: &str,
        inheritance: RowInheritance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ParamRow {
        self.create_row(
            None,
            name.to_owned(),
            Some(value.to_owned()),
            None,
            inheritance,
            window,
            cx,
        )
    }

    fn new_row(
        &mut self,
        pair: Option<&str>,
        inheritance: RowInheritance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ParamRow {
        let headers = self.is_headers();
        let (key_text, value_text) = pair
            .map(|pair| {
                if headers {
                    let (key, value) = pair.split_once(':').unwrap_or((pair, ""));
                    (key.trim().to_owned(), Some(value.trim().to_owned()))
                } else {
                    decode_pair(pair)
                }
            })
            .unwrap_or_default();
        let default_id = match &self.mode {
            FieldMode::Headers {
                assigns_default_ids: true,
                ..
            } => Some(DefaultHeaderId::next()),
            _ => None,
        };
        self.create_row(
            default_id,
            key_text,
            value_text,
            pair.map(str::to_owned),
            inheritance,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_row(
        &mut self,
        default_id: Option<DefaultHeaderId>,
        key_text: String,
        value_text: Option<String>,
        original: Option<String>,
        inheritance: RowInheritance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ParamRow {
        let id = self.next_id;
        self.next_id += 1;
        let key_placeholder = match self.mode {
            FieldMode::Headers { .. } => "Header Name",
            FieldMode::Cookies { .. } => "Cookie Name",
            FieldMode::Query { .. } | FieldMode::UrlEncoded | FieldMode::MultiPart => "Key",
        };
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(key_placeholder)
                .default_value(key_text)
        });
        let has_value = !self.is_query() || value_text.is_some();
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Value")
                .default_value(value_text.unwrap_or_default())
        });
        let subscriptions = [&key, &value].map(|field| {
            cx.subscribe_in(field, window, move |this, _, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.mark_row_edited(id);
                    this.sync_to_target(window, cx);
                }
            })
        });
        ParamRow {
            id,
            default_id,
            enabled: true,
            key,
            value,
            has_value,
            editing_header: false,
            inheritance,
            original,
            _subscriptions: subscriptions,
        }
    }

    fn set_row_enabled(
        &mut self,
        id: usize,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let headers = self.is_headers();
        let Some(row) = self.rows.iter_mut().find(|row| row.id == id) else {
            return;
        };
        if row.enabled == enabled {
            return;
        }
        row.enabled = enabled;
        if headers
            && !enabled
            && let RowInheritance::Inherited(default_id) = row.inheritance
        {
            row.inheritance = RowInheritance::Overridden(default_id);
        }
        self.sync_to_target(window, cx);
    }

    fn mark_row_edited(&mut self, id: usize) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id)
            && let RowInheritance::Inherited(default_id) = row.inheritance
        {
            row.inheritance = RowInheritance::Overridden(default_id);
        }
    }

    fn record_dismissed_default(&mut self, id: DefaultHeaderId) {
        let still_present = self
            .rows
            .iter()
            .any(|row| row.inheritance.default_id() == Some(id));
        if !still_present
            && let Some(defaults) = self.defaults_mut()
            && !defaults.dismissed.contains(&id)
        {
            defaults.dismissed.push(id);
        }
    }

    fn detach_row(&mut self, id: usize, cx: &mut Context<Self>) {
        self.mark_row_edited(id);
        cx.notify();
    }

    fn reset_row(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let default_id = match self
            .rows
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.inheritance)
        {
            Some(RowInheritance::Overridden(default_id)) => default_id,
            _ => return,
        };
        if self.defaults().is_none() {
            return;
        }
        let replacement = self.defaults().and_then(|defaults| {
            defaults
                .defaults
                .iter()
                .find(|entry| entry.id == default_id)
                .map(|entry| (entry.name.clone(), entry.value.clone()))
        });
        let Some(row) = self.rows.iter_mut().find(|row| row.id == id) else {
            return;
        };
        let Some((name, value)) = replacement else {
            row.inheritance = RowInheritance::None;
            cx.notify();
            return;
        };
        row.editing_header = false;
        row.enabled = true;
        row.inheritance = RowInheritance::Inherited(default_id);
        update_field(&row.key, name, window, cx);
        update_field(&row.value, value, window, cx);
        cx.notify();
    }

    fn remove_row(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let removed_id = self
            .rows
            .iter()
            .find(|row| row.id == id)
            .and_then(|row| row.inheritance.default_id());
        self.rows.retain(|row| row.id != id);
        if let Some(default_id) = removed_id {
            self.record_dismissed_default(default_id);
        }
        self.ensure_empty_row(window, cx);
        self.sync_to_target(window, cx);
    }

    fn sync_from_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let FieldMode::Query { url, last_query } = &self.mode else {
            return;
        };
        let url_value = url.read(cx).value();
        let (_, query, _) = split_url(&url_value);
        if last_query.as_deref() == query {
            return;
        }
        let query = query.map(str::to_owned);
        if let FieldMode::Query { last_query, .. } = &mut self.mode {
            *last_query = query.clone();
        }
        let pairs: Vec<_> = query
            .as_deref()
            .into_iter()
            .flat_map(|query| query.split('&'))
            .filter(|pair| !pair.is_empty())
            .collect();
        let enabled_indices: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.enabled.then_some(index))
            .collect();
        let mut count = 0;
        for (pair_index, pair) in pairs.into_iter().enumerate() {
            count += 1;
            if let Some(&row_index) = enabled_indices.get(pair_index) {
                let row = &mut self.rows[row_index];
                if row.original.as_deref() == Some(pair) {
                    continue;
                }
                let (key, value) = decode_pair(pair);
                update_field(&row.key, key, window, cx);
                row.has_value = value.is_some();
                update_field(&row.value, value.unwrap_or_default(), window, cx);
                row.original = Some(pair.to_owned());
            } else {
                let row = self.new_row(Some(pair), RowInheritance::None, window, cx);
                self.rows.push(row);
            }
        }
        for &row_index in enabled_indices[count.min(enabled_indices.len())..]
            .iter()
            .rev()
        {
            self.rows.remove(row_index);
        }
        self.ensure_empty_row(window, cx);
        cx.notify();
    }

    fn sync_from_headers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cookie_header = {
            let FieldMode::Cookies {
                headers,
                last_cookie_header,
            } = &self.mode
            else {
                return;
            };
            let cookie_header = headers.read(cx).cookie_header(cx);
            if *last_cookie_header == cookie_header {
                return;
            }
            cookie_header
        };
        if let FieldMode::Cookies {
            last_cookie_header, ..
        } = &mut self.mode
        {
            *last_cookie_header = cookie_header.clone();
        }
        let pairs = cookie_header
            .as_deref()
            .map(parse_cookie_header)
            .unwrap_or_default();
        let enabled_indices: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.enabled.then_some(index))
            .collect();
        for (pair_index, (name, value)) in pairs.iter().enumerate() {
            if let Some(&row_index) = enabled_indices.get(pair_index) {
                let row = &mut self.rows[row_index];
                update_field(&row.key, name.clone(), window, cx);
                row.has_value = true;
                update_field(&row.value, value.clone(), window, cx);
            } else {
                let row = self.new_cookie_row(name, value, window, cx);
                self.rows.push(row);
            }
        }
        for &row_index in enabled_indices[pairs.len().min(enabled_indices.len())..]
            .iter()
            .rev()
        {
            self.rows.remove(row_index);
        }
        self.ensure_empty_row(window, cx);
        cx.notify();
    }

    fn ensure_empty_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            let row = self.new_row(None, RowInheritance::None, window, cx);
            self.rows.push(row);
        }
    }

    fn sync_to_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.mode {
            FieldMode::Headers { .. } | FieldMode::UrlEncoded | FieldMode::MultiPart => cx.notify(),
            FieldMode::Query { url, .. } => {
                let url_field = url.clone();
                let mut query = String::new();
                for row in &mut self.rows {
                    let key = row.key.read(cx).value();
                    let value = row.has_value.then(|| row.value.read(cx).value());
                    row.original = encode_pair(&key, value.as_deref(), row.original.as_deref());
                    if row.enabled
                        && let Some(pair) = &row.original
                    {
                        if !query.is_empty() {
                            query.push('&');
                        }
                        query.push_str(pair);
                    }
                }
                let url = url_field.read(cx).value();
                let query = (!query.is_empty()).then_some(query);
                let next_url = with_query(&url, query.as_deref());
                if let FieldMode::Query { last_query, .. } = &mut self.mode {
                    *last_query = query;
                }
                if next_url != url.as_str() {
                    url_field.update(cx, |state, cx| state.replace_all(next_url, window, cx));
                }
                cx.notify();
            }
            FieldMode::Cookies { headers, .. } => {
                let headers = headers.clone();
                let next = {
                    let entries: Vec<_> = self
                        .rows
                        .iter()
                        .filter(|row| row.enabled)
                        .map(|row| (row.key.read(cx).value(), row.value.read(cx).value()))
                        .collect();
                    format_cookies(
                        entries
                            .iter()
                            .map(|(name, value)| (name.as_ref(), value.as_ref())),
                    )
                };
                let changed = if let FieldMode::Cookies {
                    last_cookie_header, ..
                } = &mut self.mode
                {
                    if *last_cookie_header == next {
                        false
                    } else {
                        *last_cookie_header = next.clone();
                        true
                    }
                } else {
                    false
                };
                if changed {
                    headers.update(cx, |headers, cx| {
                        headers.set_cookie_header(next.as_deref(), window, cx);
                    });
                }
                cx.notify();
            }
        }
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.new_row(None, RowInheritance::None, window, cx);
        if !self.is_headers() {
            row.key.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.rows.push(row);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn paste_cookie_json(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_cookies() {
            return false;
        }
        let Some(pairs) = parse_cookie_json(text) else {
            return false;
        };
        // Supersede any clipboard read already started from keydown.
        self.paste_epoch = self.paste_epoch.wrapping_add(1);
        let focused_row_id = self.focused_input(window, cx).map(|(row_id, _)| row_id);
        self.add_cookie_pairs(pairs, focused_row_id, window, cx);
        true
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<(usize, Entity<InputState>)> {
        self.rows.iter().find_map(|row| {
            if row.key.read(cx).focus_handle(cx).is_focused(window) {
                Some((row.id, row.key.clone()))
            } else if row.value.read(cx).focus_handle(cx).is_focused(window) {
                Some((row.id, row.value.clone()))
            } else {
                None
            }
        })
    }

    fn add_cookie_pairs(
        &mut self,
        pairs: Vec<(String, String)>,
        focused_row_id: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_rows: Vec<_> = pairs
            .into_iter()
            .map(|(name, value)| self.new_cookie_row(&name, &value, window, cx))
            .collect();
        let is_blank_row = |row: &ParamRow, cx: &App| {
            row.enabled
                && row.key.read(cx).value().trim().is_empty()
                && row.value.read(cx).value().trim().is_empty()
        };
        let mut removed_focused = false;
        if let Some(focused_idx) = focused_row_id.and_then(|id| {
            self.rows
                .iter()
                .position(|row| row.id == id && is_blank_row(row, cx))
        }) {
            self.rows.splice(focused_idx..=focused_idx, new_rows);
            removed_focused = true;
        } else if self.rows.iter().all(|row| is_blank_row(row, cx)) {
            removed_focused = focused_row_id.is_some();
            self.rows = new_rows;
        } else {
            while self
                .rows
                .last()
                .is_some_and(|row| is_blank_row(row, cx))
            {
                let removed = self.rows.pop().expect("Last blank row exists");
                if focused_row_id == Some(removed.id) {
                    removed_focused = true;
                }
            }
            self.rows.extend(new_rows);
        }
        if removed_focused {
            self.focus.focus(window, cx);
        }
        self.ensure_empty_row(window, cx);
        self.sync_to_target(window, cx);
        self.scroll.scroll_to_bottom();
    }

    fn handle_cookie_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_cookies() {
            return;
        }
        cx.stop_propagation();
        let focused = self.focused_input(window, cx);
        self.paste_epoch = self.paste_epoch.wrapping_add(1);
        let epoch = self.paste_epoch;
        if let Some(clipboard) = cx.read_from_clipboard() {
            self.apply_cookie_paste(clipboard, focused, window, cx);
            return;
        }
        let read = cx.read_from_clipboard_async();
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some(clipboard)) = read.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.paste_epoch == epoch && this.focus.contains_focused(window, cx) {
                        this.apply_cookie_paste(clipboard, focused, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn apply_cookie_paste(
        &mut self,
        clipboard: ClipboardItem,
        focused: Option<(usize, Entity<InputState>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = clipboard.text().filter(|text| !text.is_empty()) else {
            return;
        };
        if let Some(pairs) = parse_cookie_json(&text) {
            self.add_cookie_pairs(pairs, focused.map(|(row_id, _)| row_id), window, cx);
            return;
        }
        if let Some((_, input)) = focused
            && input.read(cx).focus_handle(cx).is_focused(window)
        {
            input.update(cx, |state, cx| {
                if state.is_editable() {
                    state.replace(text, window, cx);
                }
            });
        }
    }

    fn move_row(
        &mut self,
        source: usize,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if source != target {
            let row = self.rows.remove(source);
            self.rows.insert(target, row);
            self.sync_to_target(window, cx);
        }
    }

    fn row(&self, row: &ParamRow, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = row.id;
        let list = cx.entity_id();
        let hover = palette::get(cx).hover;
        let foreground = cx.theme().muted_foreground;
        let headers = self.is_headers();
        let cookies = self.is_cookies();
        let form = self.is_form();
        let has_checkbox = self.has_checkbox();
        let enabled = row.enabled;
        let has_inheritance_column = self.defaults().is_some();
        let (reorder_label, remove_label, toggle_label) = if headers {
            (
                "Reorder header with Up or Down",
                "Remove header",
                if enabled { "Disable header" } else { "Enable header" },
            )
        } else if cookies {
            (
                "Reorder cookie with Up or Down",
                "Remove cookie",
                if enabled { "Disable cookie" } else { "Enable cookie" },
            )
        } else if form {
            (
                "Reorder field with Up or Down",
                "Remove field",
                if enabled { "Disable field" } else { "Enable field" },
            )
        } else {
            (
                "Reorder parameter with Up or Down",
                "Remove parameter",
                if enabled { "Disable parameter" } else { "Enable parameter" },
            )
        };
        let key = row.key.read(cx).value();
        let draft = if headers || cookies || form {
            key.is_empty()
        } else {
            row.original.is_none()
        };
        let row_width = self.row_width.clone();
        let dragged_row = self.dragged_row.clone();
        let drag_style = if headers {
            DragFieldStyle::Header
        } else if cookies {
            DragFieldStyle::Cookie
        } else if form {
            DragFieldStyle::Form
        } else {
            DragFieldStyle::Query
        };
        let drag = ParamDrag {
            list,
            id,
            enabled: has_checkbox.then_some(enabled),
            key,
            value: row.has_value.then(|| row.value.read(cx).value()),
            style: drag_style,
            inheritance_slot: has_inheritance_column.then(|| row.inheritance.as_drag_badge()),
            width: Pixels::ZERO,
        };
        div()
            .id(("query-param", id))
            .role(Role::ListItem)
            .group("query-param-row")
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .rounded(cx.theme().radius)
            .when(
                cx.has_active_drag() && self.dragged_row.get() == Some(id),
                |row| row.opacity(0.0),
            )
            .can_drop(move |drag, _, _| {
                drag.downcast_ref::<ParamDrag>()
                    .is_some_and(|drag| drag.list == list && drag.id != id)
            })
            .drag_over(move |style, drag: &ParamDrag, _, _| {
                if drag.list == list && drag.id != id {
                    style.bg(hover)
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, drag: &ParamDrag, window, cx| {
                let source = this.rows.iter().position(|row| row.id == drag.id);
                let target = this.rows.iter().position(|row| row.id == id);
                if let (Some(source), Some(target)) = (source, target) {
                    this.move_row(source, target, window, cx);
                }
            }))
            .child(
                div()
                    .id("drag-handle")
                    .aria_label(reorder_label)
                    .tab_index(0)
                    .flex()
                    .size_6()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .cursor(CursorStyle::OpenHand)
                    .rounded(cx.theme().radius)
                    .opacity(0.0)
                    .group_hover("query-param-row", |style| style.opacity(1.0))
                    .focus_visible(move |style| style.opacity(1.0).bg(hover))
                    .child(small_icon(DRAG_ICON, foreground))
                    .on_drag(drag, move |drag, _, _, cx| {
                        dragged_row.set(Some(id));
                        cx.new(|_| ParamDrag {
                            width: row_width.get(),
                            ..drag.clone()
                        })
                    })
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let Some(index) = this.rows.iter().position(|row| row.id == id) else {
                            return;
                        };
                        let target = match event.keystroke.key.as_str() {
                            "up" => index.saturating_sub(1),
                            "down" => (index + 1).min(this.rows.len() - 1),
                            _ => return,
                        };
                        cx.stop_propagation();
                        this.move_row(index, target, window, cx);
                    }))
                    .track_unfocused_cursor(),
            )
            .when(has_checkbox, |view| {
                view.child(
                    div()
                        .id(("field-toggle-cell", id))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .child(
                            Checkbox::new(("field-enabled", id))
                                .indicator_color(palette::get(cx).foreground)
                                .with_size(Size::Small)
                                .cursor_pointer()
                                .checked(enabled)
                                .tooltip(toggle_label)
                                .accessibility_label(toggle_label)
                                .on_change(cx.listener(move |this, checked: &bool, window, cx| {
                                    this.set_row_enabled(id, *checked, window, cx);
                                })),
                        )
                        .track_unfocused_cursor(),
                )
            })
            .map(|view| {
                if headers {
                    view.child(self.header_key(row, draft, cx)).child(
                        param_field(draft, cx)
                            .when(!enabled, |field| field.opacity(0.5))
                            .child(field_input(&row.value, "Header value")),
                    )
                } else if cookies {
                    view.child(
                        param_field(draft, cx)
                            .when(!enabled, |field| field.opacity(0.5))
                            .child(field_input(&row.key, "Cookie name")),
                    )
                    .child(
                        param_field(draft, cx)
                            .when(!enabled, |field| field.opacity(0.5))
                            .child(field_input(&row.value, "Cookie value")),
                    )
                } else if form {
                    view.child(
                        param_field(draft, cx)
                            .when(!enabled, |field| field.opacity(0.5))
                            .child(field_input(&row.key, "Field key")),
                    )
                    .child(
                        param_field(draft, cx)
                            .when(!enabled, |field| field.opacity(0.5))
                            .child(field_input(&row.value, "Field value")),
                    )
                } else {
                    view.child(
                        param_field(draft, cx)
                            .when(!enabled, |field| field.opacity(0.5))
                            .child(field_input(&row.key, "Parameter key")),
                    )
                    .child(self.value_field(row, cx))
                }
            })
            .child(
                action_button("remove-param", cx)
                    .with_size(Size::Small)
                    .tooltip(remove_label)
                    .accessibility_label(remove_label)
                    .icon(small_icon(DELETE_ICON, foreground))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.remove_row(id, window, cx);
                    })),
            )
            .when(has_inheritance_column, |view| match row.inheritance {
                RowInheritance::Inherited(_) => view.child(inheritance_button(
                    ("header-inheritance", id),
                    true,
                    "Override inherited header",
                    "Reset header to default",
                    cx.listener(move |this, _, _, cx| this.detach_row(id, cx)),
                    cx,
                )),
                RowInheritance::Overridden(_) => view.child(inheritance_button(
                    ("header-inheritance", id),
                    false,
                    "Override inherited header",
                    "Reset header to default",
                    cx.listener(move |this, _, window, cx| this.reset_row(id, window, cx)),
                    cx,
                )),
                RowInheritance::None => view.child(div().size_6().flex_none()),
            })
    }

    fn header_key(
        &self,
        row: &ParamRow,
        draft: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = row.id;
        let owner = cx.weak_entity();
        let name = row.key.read(cx).value();
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let placeholder = param_placeholder_color(cx);
        let chevron = field_button_icon(CHEVRON_ICON, rems(0.75), muted, true, cx);
        let button = field_button("header-key-options", cx)
            .with_size(Size::Small)
            .cursor_pointer()
            .accessibility_label("Header name options")
            .map(|button| {
                if row.editing_header {
                    button.child(chevron).min_w_6().flex_none()
                } else {
                    let empty = name.is_empty();
                    button.w_full().px_2().child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if empty { placeholder } else { foreground })
                                    .child(if empty { "Header Name".into() } else { name }),
                            )
                            .child(chevron),
                    )
                }
            });
        let picker = Popover::new(("header-name-picker", id))
            .trigger(button)
            .p_2()
            .content(move |_, window, cx| {
                let popover = cx.weak_entity();
                let owner = owner.clone();
                window.use_keyed_state(("header-search-state", id), cx, move |window, cx| {
                    HeaderPicker::new(
                        popover,
                        move |name, window, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                if let Some(row) = this.rows.iter_mut().find(|row| row.id == id) {
                                    row.editing_header = name.is_none();
                                    if let Some(name) = name {
                                        if row.key.read(cx).value().as_str() != name {
                                            if let RowInheritance::Inherited(default_id) =
                                                row.inheritance
                                            {
                                                row.inheritance =
                                                    RowInheritance::Overridden(default_id);
                                            }
                                            update_field(&row.key, name.to_owned(), window, cx);
                                        }
                                    } else {
                                        let focus = row.key.read(cx).focus_handle(cx);
                                        window.on_next_frame(move |window, cx| {
                                            focus.focus(window, cx)
                                        });
                                    }
                                    cx.notify();
                                }
                            });
                        },
                        window,
                        cx,
                    )
                })
            });
        param_field(draft, cx)
            .when(!row.enabled, |field| field.opacity(0.5))
            .when(!row.editing_header, |field| {
                field.flex_col().items_stretch().justify_center()
            })
            .when(row.editing_header, |field| {
                field.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(field_input(&row.key, "Header name")),
                )
            })
            .child(picker)
    }

    fn value_field(&self, row: &ParamRow, cx: &Context<Self>) -> impl IntoElement + use<> {
        let id = row.id;
        let has_value = row.has_value;
        let owner = cx.weak_entity();
        let muted = cx.theme().muted_foreground;
        let placeholder = param_placeholder_color(cx);
        let chevron = field_button_icon(CHEVRON_ICON, rems(0.75), muted, true, cx);
        let button = field_button("param-value-type", cx)
            .with_size(Size::Small)
            .cursor_pointer()
            .accessibility_label(if has_value {
                "Parameter value options"
            } else {
                "No Value"
            })
            .map(|button| {
                if has_value {
                    button.child(chevron).min_w_6().flex_none()
                } else {
                    button.w_full().px_2().child(
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .text_color(placeholder)
                            .child("No Value")
                            .child(chevron),
                    )
                }
            })
            .dropdown_menu(move |menu, _, _| {
                [false, true]
                    .into_iter()
                    .fold(menu.with_size(Size::Small), |menu, edit| {
                        let owner = owner.clone();
                        let item = checked_menu_item(
                            if edit { "Edit" } else { "No Value" },
                            has_value == edit,
                        );
                        menu.item(item.on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                if let Some(row) = this.rows.iter_mut().find(|row| row.id == id) {
                                    row.has_value = edit;
                                    if edit {
                                        let focus = row.value.read(cx).focus_handle(cx);
                                        window.on_next_frame(move |window, cx| {
                                            focus.focus(window, cx)
                                        });
                                    }
                                    this.sync_to_target(window, cx);
                                }
                            });
                        }))
                    })
            });
        param_field(row.original.is_none(), cx)
            .when(!row.enabled, |field| field.opacity(0.5))
            .when(!has_value, |field| {
                field.flex_col().items_stretch().justify_center()
            })
            .when(has_value, |field| {
                field.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(field_input(&row.value, "Parameter value")),
                )
            })
            .child(button)
    }
}

impl Render for RequestFields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row_width = self.row_width.clone();
        let add_label = match self.mode {
            FieldMode::Headers { .. } => "Add header",
            FieldMode::Cookies { .. } => "Add cookie",
            FieldMode::Query { .. } => "Add parameter",
            FieldMode::UrlEncoded | FieldMode::MultiPart => "Add field",
        };
        let has_checkbox = self.has_checkbox();
        let list = div()
            .id("query-parameter-scroll")
            .size_full()
            .min_h_0()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .pt_4()
            .pr_4()
            .child(
                div()
                    .on_children_prepainted(move |rows, _, _| {
                        if let Some(row) = rows.first() {
                            row_width.set(row.size.width);
                        }
                    })
                    .id("query-parameter-rows")
                    .role(Role::List)
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_1()
                    .children(self.rows.iter().map(|row| self.row(row, cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .when(!has_checkbox, |el| el.pl_8())
                    .when(has_checkbox, |el| el.pl(rems(3.375)))
                    .child(
                        action_button("add-query-param", cx)
                            .with_size(Size::Small)
                            .tooltip(add_label)
                            .accessibility_label(add_label)
                            .icon(small_icon(ADD_ICON, cx.theme().muted_foreground))
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            );
        div()
            .id("query-parameters")
            .size_full()
            .min_h_0()
            .relative()
            .when(self.is_cookies(), |pane| {
                pane.key_context("RequestCookies")
                    .track_focus(&self.focus)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            if !this.focus.contains_focused(window, cx) {
                                this.focus.focus(window, cx);
                            }
                        }),
                    )
                    .capture_action(cx.listener(|this, _: &Paste, window, cx| {
                        this.handle_cookie_paste(window, cx);
                    }))
            })
            .child(list)
            .vertical_scrollbar(&self.scroll)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragFieldStyle {
    Query,
    Header,
    Cookie,
    Form,
}

#[derive(Clone)]
struct ParamDrag {
    list: EntityId,
    id: usize,
    enabled: Option<bool>,
    key: SharedString,
    value: Option<SharedString>,
    style: DragFieldStyle,
    inheritance_slot: Option<Option<bool>>,
    width: Pixels,
}

impl Render for ParamDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let placeholder = param_placeholder_color(cx);
        let key_empty = self.key.is_empty();
        let disabled = self.enabled == Some(false);
        let draft =
            key_empty && (self.style != DragFieldStyle::Query || self.value.is_none());
        div()
            .w(self.width)
            .flex()
            .items_center()
            .gap_2()
            .rounded(cx.theme().radius)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .font_family(cx.theme().font_family.clone())
            .text_sm()
            .child(
                div()
                    .size_6()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(small_icon(DRAG_ICON, muted)),
            )
            .when_some(self.enabled, |view, enabled| {
                view.child(
                    Checkbox::new(("drag-field-enabled", self.id))
                        .indicator_color(palette::get(cx).foreground)
                        .with_size(Size::Small)
                        .checked(enabled),
                )
            })
            .child(
                param_field(draft, cx)
                    .when(disabled, |field| field.opacity(0.5))
                    .px_2()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(key_empty, |text| text.text_color(placeholder))
                            .child(if key_empty {
                                match self.style {
                                    DragFieldStyle::Header => "Header Name".into(),
                                    DragFieldStyle::Cookie => "Cookie Name".into(),
                                    DragFieldStyle::Query | DragFieldStyle::Form => "Key".into(),
                                }
                            } else {
                                self.key.clone()
                            }),
                    )
                    .when(self.style == DragFieldStyle::Header, |field| {
                        field.child(small_icon(CHEVRON_ICON, muted).with_size(Size::XSmall))
                    }),
            )
            .child(
                param_field(draft, cx)
                    .when(disabled, |field| field.opacity(0.5))
                    .px_2()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(
                                self.value.as_ref().is_none_or(|value| value.is_empty()),
                                |text| text.text_color(placeholder),
                            )
                            .child(match &self.value {
                                None => "No Value".into(),
                                Some(value) if value.is_empty() => "Value".into(),
                                Some(value) => value.clone(),
                            }),
                    )
                    .when(self.style == DragFieldStyle::Query, |field| {
                        field.child(small_icon(CHEVRON_ICON, muted).with_size(Size::XSmall))
                    }),
            )
            .child(
                div()
                    .size_6()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(small_icon(DELETE_ICON, muted)),
            )
            .when_some(self.inheritance_slot, |view, badge| {
                view.child(
                    div()
                        .size_6()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when_some(badge, |slot, inherited| {
                            if inherited {
                                slot.child(inherited_icon())
                            } else {
                                slot.child(reset_icon())
                            }
                        }),
                )
            })
    }
}

pub(super) fn param_field(draft: bool, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h_7()
        .flex()
        .items_center()
        .border_1()
        .border_color(cx.theme().border.opacity(0.5))
        .rounded(cx.theme().radius)
        .when(draft, |field| field.border_dashed())
}

pub(super) fn param_placeholder_color(cx: &App) -> Hsla {
    cx.theme()
        .highlight_theme
        .style
        .editor_line_number
        .unwrap_or(cx.theme().muted_foreground)
}

fn parse_form_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let (key, value) = match line.split_once('=') {
                Some((key, value)) => (key.trim(), value),
                None => (line.trim(), ""),
            };
            (!key.is_empty()).then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

fn update_field(field: &Entity<InputState>, text: String, window: &mut Window, cx: &mut App) {
    if field.read(cx).value().as_str() != text {
        field.update(cx, |state, cx| state.set_value(text, window, cx));
    }
}

fn parse_cookie_header(value: &str) -> Vec<(String, String)> {
    value
        .split(';')
        .filter_map(|segment| {
            let segment = segment.trim();
            if segment.is_empty() {
                return None;
            }
            let (name, value) = match segment.split_once('=') {
                Some((name, value)) => (name.trim(), value.trim()),
                None => (segment, ""),
            };
            (!name.is_empty() || !value.is_empty())
                .then(|| (name.to_owned(), value.to_owned()))
        })
        .collect()
}

fn format_cookies<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let mut header = String::new();
    for (name, value) in pairs {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(name);
        header.push('=');
        header.push_str(value.trim());
    }
    (!header.is_empty()).then_some(header)
}

struct OrderedCookieMap(Vec<(String, String)>);

impl<'de> Deserialize<'de> for OrderedCookieMap {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct CookieVisitor;

        impl<'de> Visitor<'de> for CookieVisitor {
            type Value = OrderedCookieMap;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a JSON object of cookie key-value pairs")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut pairs: Vec<(String, String)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, serde_json::Value>()? {
                    let value = match value {
                        serde_json::Value::String(text) => text,
                        serde_json::Value::Number(number) => number.to_string(),
                        serde_json::Value::Bool(flag) => flag.to_string(),
                        serde_json::Value::Null => String::new(),
                        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
                            return Err(de::Error::custom("cookie values must be scalar"));
                        }
                    };
                    let key = key.trim();
                    if key.is_empty() {
                        continue;
                    }
                    if let Some(existing) = pairs
                        .iter_mut()
                        .find(|(existing_key, _)| existing_key == key)
                    {
                        existing.1 = value;
                    } else {
                        pairs.push((key.to_owned(), value));
                    }
                }
                Ok(OrderedCookieMap(pairs))
            }
        }

        deserializer.deserialize_map(CookieVisitor)
    }
}

fn parse_cookie_json(text: &str) -> Option<Vec<(String, String)>> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
        return None;
    }
    let OrderedCookieMap(pairs) = serde_json::from_str(trimmed).ok()?;
    (!pairs.is_empty()).then_some(pairs)
}

#[cfg(test)]
mod tests {
    use super::{format_cookies, parse_cookie_header, parse_cookie_json, parse_form_lines};

    #[test]
    fn parses_form_lines_preserving_values_and_equals() {
        assert_eq!(parse_form_lines(""), Vec::new());
        assert_eq!(parse_form_lines("  \n\r\n "), Vec::new());
        assert_eq!(
            parse_form_lines("  key = val \n token=a=b==\n  bare \n =no_key"),
            vec![
                ("key".into(), " val ".into()),
                ("token".into(), "a=b==".into()),
                ("bare".into(), String::new()),
            ]
        );
    }

    #[test]
    fn parses_cookie_header_pairs_preserving_equals_in_values() {
        assert_eq!(parse_cookie_header(""), Vec::new());
        assert_eq!(parse_cookie_header("  ;  ; "), Vec::new());
        assert_eq!(
            parse_cookie_header("session=abc==; theme=dark; bare; empty=; session=next"),
            vec![
                ("session".into(), "abc==".into()),
                ("theme".into(), "dark".into()),
                ("bare".into(), String::new()),
                ("empty".into(), String::new()),
                ("session".into(), "next".into()),
            ]
        );
    }

    #[test]
    fn formats_cookie_pairs_skipping_blank_names() {
        assert_eq!(format_cookies([("", "ignored"), ("  ", "x")]), None);
        assert_eq!(
            format_cookies([
                (" session ", " abc== "),
                ("", "skip"),
                ("theme", ""),
                ("lang", "en"),
            ]),
            Some("session=abc==; theme=; lang=en".into())
        );
    }

    #[test]
    fn parses_cookie_json_object_preserving_order_and_scalars() {
        assert_eq!(parse_cookie_json("{}"), None);
        assert_eq!(parse_cookie_json("[]"), None);
        assert_eq!(parse_cookie_json("session=abc"), None);
        assert_eq!(parse_cookie_json("{\"nested\": {}}"), None);
        assert_eq!(parse_cookie_json("{\"   \": \"ignored\"}"), None);
        assert_eq!(
            parse_cookie_json(
                "  {\n  \"session\": \"abc==\",\n  \"count\": 42,\n  \"ok\": true,\n  \"empty\": null,\n  \"  \": \"skip\",\n  \"session\": \"updated\"\n}  "
            ),
            Some(vec![
                ("session".into(), "updated".into()),
                ("count".into(), "42".into()),
                ("ok".into(), "true".into()),
                ("empty".into(), String::new()),
            ])
        );
    }
}
