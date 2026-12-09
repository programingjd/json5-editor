use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

use gpui_kit::base::{FocusTrapElement as _, StyledExt as _, UnfocusedCursorExt as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    input::{Textarea, TextareaState},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use gpui_kit::{
    App, AppContext as _, Context, Div, ElementId, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TextStyleRefinement,
    WeakEntity, Window, accesskit::Role, div, prelude::FluentBuilder as _, relative, rems,
};
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;

use crate::{
    buttons::{action_button, archive_icon, disclosure_icon, modal_overlay},
    client::Workspace,
    palette,
    request_search::RequestSearch,
    request_tags::{RequestTag, TagCatalog, clickable_tag_chip_badge},
};

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct RequestDates {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<RequestTimestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_run_at: Option<RequestTimestamp>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(untagged)]
enum RequestTimestamp {
    Zoned {
        epoch_ms: u64,
        utc_offset_minutes: i16,
    },
    Legacy(u64),
}

impl RequestTimestamp {
    fn now() -> Self {
        let date = js_sys::Date::new_0();
        Self::Zoned {
            epoch_ms: date.get_time() as u64,
            utc_offset_minutes: -date.get_timezone_offset() as i16,
        }
    }

    fn display(self) -> Option<String> {
        const MAX_DATE_MS: f64 = 8_640_000_000_000_000.0;
        let (epoch_ms, offset) = match self {
            Self::Zoned {
                epoch_ms,
                utc_offset_minutes,
            } => (epoch_ms, Some(utc_offset_minutes)),
            Self::Legacy(epoch_ms) => (epoch_ms, None),
        };
        let epoch_ms = epoch_ms as f64;
        if epoch_ms > MAX_DATE_MS {
            return None;
        }
        let offset = offset.map(f64::from).unwrap_or_else(|| {
            -js_sys::Date::new(&JsValue::from_f64(epoch_ms)).get_timezone_offset()
        });
        // Shift by the recorded offset, then read UTC fields to avoid applying the current zone.
        let local_ms = epoch_ms + offset * 60_000.0;
        if local_ms.abs() > MAX_DATE_MS {
            return None;
        }
        let date = js_sys::Date::new(&JsValue::from_f64(local_ms));
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            date.get_utc_full_year(),
            date.get_utc_month() + 1,
            date.get_utc_date(),
            date.get_utc_hours(),
            date.get_utc_minutes(),
        ))
    }
}

impl RequestDates {
    pub(super) fn new_request() -> Self {
        Self {
            created_at: Some(RequestTimestamp::now()),
            last_run_at: None,
        }
    }

    pub(super) fn mark_run(&mut self) {
        self.last_run_at = Some(RequestTimestamp::now());
    }

    pub(super) fn has_run(self) -> bool {
        self.last_run_at.is_some()
    }

    pub(super) fn label(self) -> String {
        format!(
            "Created {} · Last run {}",
            self.created_at
                .and_then(RequestTimestamp::display)
                .as_deref()
                .unwrap_or("—"),
            self.last_run_at
                .and_then(RequestTimestamp::display)
                .as_deref()
                .unwrap_or("—")
        )
    }
}

#[cfg(test)]
#[test]
fn request_timestamps_keep_offsets_and_accept_legacy_values() {
    let raw = r#"{"created_at":1760000000000,"last_run_at":{"epoch_ms":1760000001000,"utc_offset_minutes":330}}"#;
    let dates: RequestDates = serde_json::from_str(raw).unwrap();
    assert_eq!(
        dates.created_at,
        Some(RequestTimestamp::Legacy(1760000000000))
    );
    assert_eq!(
        dates.last_run_at,
        Some(RequestTimestamp::Zoned {
            epoch_ms: 1760000001000,
            utc_offset_minutes: 330
        }),
    );
    assert_eq!(serde_json::to_string(&dates).unwrap(), raw);
}

#[derive(Deserialize)]
pub(super) struct SavedRequestEntry {
    id: SharedString,
    #[serde(default)]
    revision: Option<SharedString>,
    method: SharedString,
    url: SharedString,
    #[serde(default)]
    name: Option<SharedString>,
    #[serde(default)]
    archive_id: Option<SharedString>,
    #[serde(default)]
    tags: Vec<RequestTag>,
    #[serde(flatten)]
    dates: RequestDates,
    #[serde(default)]
    open: bool,
    /// A history row whose tab is open in another window. Clearing history keeps it.
    #[serde(default)]
    open_elsewhere: bool,
    #[serde(skip)]
    open_tab: Option<(u32, Hsla)>,
}

impl SavedRequestEntry {
    pub(super) fn open(
        id: u32,
        method: &str,
        url: String,
        name: Option<SharedString>,
        archive_id: Option<SharedString>,
        tags: Vec<RequestTag>,
        color: Hsla,
        dates: RequestDates,
    ) -> Self {
        Self {
            id: format!("open:{id}").into(),
            revision: None,
            method: method.to_owned().into(),
            url: url.into(),
            name,
            archive_id,
            tags,
            dates,
            open: true,
            open_elsewhere: false,
            open_tab: Some((id, color)),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn revision(&self) -> Option<&str> {
        self.revision.as_deref()
    }

    pub(super) fn open_history_tab_id(&self) -> Option<u32> {
        self.open.then(|| self.open_tab.map(|(id, _)| id)).flatten()
    }

    /// Clearing history keeps the rows of tabs open in any window.
    fn kept_on_clear(&self) -> bool {
        self.open_history_tab_id().is_some() || self.open_elsewhere
    }

    pub(super) fn set_id(&mut self, id: SharedString) {
        self.id = id;
    }

    pub(super) fn set_open_tab(&mut self, tab: impl FnOnce(&str) -> Option<(u32, Hsla)>) {
        self.open_tab = tab(&self.id);
    }

    pub(super) fn retain_archive_id(&mut self, keep: impl FnOnce(&str) -> bool) {
        if self.archive_id.as_deref().is_some_and(|id| !keep(id)) {
            self.archive_id = None;
        }
    }

    pub(super) fn source(&self) -> (RequestList, &str) {
        RequestList::Search.source(&self.id)
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn method(&self) -> &str {
        &self.method
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn name(&self) -> Option<&SharedString> {
        self.name.as_ref()
    }

    pub(super) fn dates(&self) -> RequestDates {
        self.dates
    }

    pub(super) fn archive_id(&self) -> Option<&str> {
        self.archive_id.as_deref()
    }

    pub(super) fn tags(&self) -> &[RequestTag] {
        &self.tags
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestList {
    Archive,
    History,
    Search,
}

impl RequestList {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::History => "history",
            Self::Search => "search",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Archive => "Archived requests",
            Self::History => "Request history",
            Self::Search => "Search requests",
        }
    }

    fn empty_message(self) -> &'static str {
        match self {
            Self::Archive => "No archived requests yet.",
            Self::History => "No requests in history yet.",
            Self::Search => "No matching requests.",
        }
    }

    fn clear_accessibility_label(self) -> &'static str {
        match self {
            Self::Archive => "Clear archived requests",
            Self::History => "Clear request history",
            Self::Search => "Clear requests",
        }
    }

    pub(super) fn source(self, id: &str) -> (Self, &str) {
        if self != Self::Search {
            return (self, id);
        }
        if let Some(id) = id.strip_prefix("archive:") {
            (Self::Archive, id)
        } else {
            (Self::History, id.strip_prefix("history:").unwrap_or(id))
        }
    }
}

#[derive(Deserialize)]
pub(super) struct SavedRequestPreview {
    headers: SharedString,
    body: SavedRequestBody,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SavedRequestBody {
    Empty,
    Text {
        text: SharedString,
    },
    Attachment {
        name: SharedString,
        media_type: SharedString,
    },
}

struct PreviewText {
    state: Entity<TextareaState>,
    height_rems: f32,
}

impl PreviewText {
    fn new(
        text: SharedString,
        max_lines: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let lines = text.split('\n').take(max_lines).count();
        let style = TextStyleRefinement {
            font_family: Some(cx.theme().mono_font_family.clone()),
            ..Default::default()
        };
        let state = cx.new(|cx| {
            window.with_text_style(Some(style), |window| {
                TextareaState::new(window, cx).default_value(text)
            })
        });
        Some(Self {
            state,
            height_rems: 0.75 + lines as f32 * 1.25,
        })
    }

    fn render(&self, label: &'static str, cx: &App) -> Textarea {
        Textarea::new(&self.state)
            .readonly(true)
            .with_size(Size::Small)
            .aria_label(label)
            .font_family(cx.theme().mono_font_family.clone())
            .text_color(palette::get(cx).foreground.opacity(0.67))
            .h(rems(self.height_rems))
            .w_full()
    }
}

pub(super) struct ExpandedRequest {
    headers: Option<PreviewText>,
    body: Option<PreviewText>,
    attachment: Option<(SharedString, SharedString)>,
}

impl ExpandedRequest {
    pub(super) fn new(preview: SavedRequestPreview, window: &mut Window, cx: &mut App) -> Self {
        let (body, attachment) = match preview.body {
            SavedRequestBody::Text { text } => (PreviewText::new(text, 8, window, cx), None),
            SavedRequestBody::Attachment { name, media_type } => (None, Some((name, media_type))),
            SavedRequestBody::Empty => (None, None),
        };
        Self {
            headers: PreviewText::new(preview.headers, 4, window, cx),
            body,
            attachment,
        }
    }

    pub(super) fn render(&self, cx: &App) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        div()
            .pl_7()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .child(div().font_bold().child("Headers"))
            .when_some(self.headers.as_ref(), |view, headers| {
                view.child(headers.render("Saved request headers", cx))
            })
            .when(self.headers.is_none(), |view| {
                view.child(div().text_color(muted).child("No headers"))
            })
            .child(div().font_bold().child("Body"))
            .when_some(self.body.as_ref(), |view, body| {
                view.child(body.render("Saved request body", cx))
            })
            .when_some(self.attachment.as_ref(), |view, (name, media_type)| {
                view.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .min_w_0()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(palette::get(cx).foreground.opacity(0.67))
                        .child(div().truncate().child(name.clone()))
                        .when(!media_type.is_empty(), |line| {
                            line.child(div().text_color(muted).child(media_type.clone()))
                        }),
                )
            })
            .when(self.body.is_none() && self.attachment.is_none(), |view| {
                view.child(div().text_color(muted).child("No body"))
            })
    }
}

enum DeleteConfirmation {
    Single {
        id: SharedString,
        revision: SharedString,
    },
    Clear,
}

pub(super) struct SavedRequestsPane {
    workspace: WeakEntity<Workspace>,
    tag_catalog: Entity<TagCatalog>,
    list: RequestList,
    search: Option<RequestSearch>,
    searched: bool,
    results_expanded: bool,
    pending_search: Option<u32>,
    last_search_id: Option<u32>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    entries: Vec<SavedRequestEntry>,
    expanded: HashMap<SharedString, (Option<SharedString>, Result<ExpandedRequest, SharedString>)>,
    restoring: bool,
    deleting: bool,
    exporting: bool,
    confirm_delete: Option<DeleteConfirmation>,
    error: Option<SharedString>,
    _tag_catalog_subscription: Subscription,
}

impl SavedRequestsPane {
    pub(super) fn new(
        workspace: WeakEntity<Workspace>,
        tag_catalog: Entity<TagCatalog>,
        list: RequestList,
        entries: Result<Vec<SavedRequestEntry>, String>,
        restoring: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (entries, error) = match entries {
            Ok(entries) => (entries, None),
            Err(error) => (Vec::new(), Some(error.into())),
        };
        let search = (list == RequestList::Search)
            .then(|| RequestSearch::new(tag_catalog.clone(), window, cx));
        let tag_catalog_subscription = cx.observe(&tag_catalog, |_, _, cx| cx.notify());
        Self {
            workspace,
            tag_catalog,
            list,
            search,
            searched: false,
            results_expanded: true,
            pending_search: None,
            last_search_id: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            entries,
            expanded: HashMap::new(),
            restoring,
            deleting: false,
            exporting: false,
            confirm_delete: None,
            error,
            _tag_catalog_subscription: tag_catalog_subscription,
        }
    }

    pub(super) fn search_mut(&mut self) -> Option<&mut RequestSearch> {
        self.search.as_mut()
    }

    fn is_busy(&self) -> bool {
        self.restoring || self.deleting || self.exporting
    }

    fn clearable_count_in(list: RequestList, entries: &[SavedRequestEntry]) -> usize {
        match list {
            RequestList::Archive => entries.len(),
            RequestList::History => entries
                .iter()
                .filter(|entry| !entry.kept_on_clear())
                .count(),
            RequestList::Search => 0,
        }
    }

    fn has_clearable_entries(&self) -> bool {
        Self::clearable_count_in(self.list, &self.entries) > 0
    }

    fn cancel_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting {
            return;
        }
        self.confirm_delete = None;
        self.error = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn run_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(search) = &mut self.search else {
            return;
        };
        if !search.validate_dates(window, cx) {
            cx.notify();
            return;
        }
        let query = search.query(cx);
        let include_open_tabs = search.includes_open_tabs();
        search.collapse();
        self.focus.focus(window, cx);
        self.searched = true;
        self.results_expanded = true;
        self.entries.clear();
        self.expanded.clear();
        self.last_search_id = None;
        self.error = None;
        static NEXT_SEARCH: AtomicU32 = AtomicU32::new(0);
        let id = NEXT_SEARCH.fetch_add(1, Ordering::Relaxed);
        self.pending_search = Some(id);
        let result = self
            .workspace
            .read_with(cx, |workspace, cx| {
                workspace.start_request_search(id, &query, include_open_tabs, cx)
            })
            .map_err(|error| error.to_string())
            .and_then(|result| result);
        if let Err(error) = result {
            self.finish_search(id, Err(error), cx);
        }
        cx.notify();
    }

    pub(super) fn is_waiting_for_search(&self, id: u32) -> bool {
        self.pending_search == Some(id)
    }

    pub(super) fn finish_search(
        &mut self,
        id: u32,
        result: Result<Vec<SavedRequestEntry>, String>,
        cx: &mut Context<Self>,
    ) {
        self.pending_search = None;
        self.last_search_id = result.is_ok().then_some(id);
        self.reload(result, cx);
    }

    pub(super) fn list(&self) -> RequestList {
        self.list
    }

    pub(super) fn set_restore_status(
        &mut self,
        restoring: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.restoring = restoring;
        self.error = error.map(Into::into);
        cx.notify();
    }

    pub(super) fn set_export_status(
        &mut self,
        exporting: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.exporting = exporting;
        self.error = error.map(Into::into);
        cx.notify();
    }

    pub(super) fn finish_delete(
        &mut self,
        deleted: Option<(&SharedString, RequestList, &str)>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deleting = false;
        self.confirm_delete = None;
        if let Some((row_id, list, source_id)) = deleted {
            self.entries.retain(|entry| entry.id != *row_id);
            if list == RequestList::Archive {
                for entry in &mut self.entries {
                    entry.retain_archive_id(|id| id != source_id);
                }
            }
            self.expanded.remove(row_id);
            self.error = None;
        } else {
            self.error = error.map(Into::into);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn finish_clear(
        &mut self,
        list: RequestList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deleting = false;
        self.confirm_delete = None;
        self.error = None;
        if self.list == list {
            match list {
                RequestList::Archive => {
                    self.entries.clear();
                    self.expanded.clear();
                }
                RequestList::History => {
                    self.entries.retain(SavedRequestEntry::kept_on_clear);
                    self.expanded
                        .retain(|id, _| self.entries.iter().any(|entry| entry.id == *id));
                }
                RequestList::Search => {}
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn export_results(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() || self.entries.is_empty() {
            return;
        }
        let Some(search_id) = self.last_search_id else {
            self.error = Some("The matching requests are no longer available to export.".into());
            cx.notify();
            return;
        };
        self.exporting = true;
        self.error = None;
        let row_ids: Vec<&str> = self.entries.iter().map(SavedRequestEntry::id).collect();
        let result = self.workspace.update(cx, |workspace, _| {
            workspace.export_search_results(search_id, &row_ids)
        });
        if let Err(error) = result
            .map_err(|error| error.to_string())
            .and_then(|res| res)
        {
            self.exporting = false;
            self.error = Some(error.into());
        }
        cx.notify();
    }

    pub(super) fn reload(
        &mut self,
        entries: Result<Vec<SavedRequestEntry>, String>,
        cx: &mut Context<Self>,
    ) {
        match entries {
            Ok(entries) => {
                self.expanded.retain(|id, (rev, _)| {
                    rev.as_deref().is_some_and(|cached_rev| {
                        !cached_rev.is_empty()
                            && entries.iter().any(|entry| {
                                entry.id == *id && entry.revision.as_deref() == Some(cached_rev)
                            })
                    })
                });
                if !self.deleting {
                    match &self.confirm_delete {
                        Some(DeleteConfirmation::Single {
                            id: confirm_id,
                            revision: confirm_rev,
                        }) if !entries.iter().any(|entry| {
                            entry.id == *confirm_id
                                && entry.revision.as_deref().unwrap_or("") == confirm_rev.as_ref()
                        }) =>
                        {
                            self.confirm_delete = None;
                        }
                        Some(DeleteConfirmation::Clear)
                            if Self::clearable_count_in(self.list, &entries) == 0 =>
                        {
                            self.confirm_delete = None;
                        }
                        _ => {}
                    }
                }
                self.entries = entries;
            }
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting {
            return;
        }
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.close_saved_requests(window, cx)
        });
    }

    pub(super) fn open_tag_view(
        &self,
        tag_name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.deleting {
            return;
        }
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.open_tags_view(Some(tag_name), window, cx)
        });
    }

    fn result_summary(&self, cx: &mut Context<Self>) -> Div {
        let count = self.entries.len();
        let label = if count == 1 {
            "1 result".to_owned()
        } else {
            format!("{count} results")
        };
        let busy = self.is_busy() || self.confirm_delete.is_some();
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .when(count == 0, |line| {
                line.child(div().px_2().child(label.clone()))
            })
            .when(count > 0, |line| {
                let action = if self.results_expanded {
                    "Collapse"
                } else {
                    "Expand"
                };
                line.child(
                    action_button("toggle-request-search-results", cx)
                        .with_size(Size::Small)
                        .icon(disclosure_icon(self.results_expanded))
                        .accessibility_label(format!("{action} results, {label}"))
                        .label(label.clone())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.results_expanded = !this.results_expanded;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("export-request-search-results")
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .hover(palette::get(cx).hover)
                                .active(palette::get(cx).active),
                        )
                        .with_size(Size::Small)
                        .border_1()
                        .border_color(cx.theme().border)
                        .icon(
                            Icon::default()
                                .data(include_bytes!("../../../assets/icons/download.svg")),
                        )
                        .label(if self.exporting {
                            "Exporting…"
                        } else {
                            "Export"
                        })
                        .accessibility_label("Export search results as JSON")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.export_results(cx))),
                )
            })
    }

    fn entry_target<'a>(
        &self,
        id: &'a str,
    ) -> (RequestList, &'a str, Option<u32>, Option<SharedString>) {
        let entry = self.entries.iter().find(|entry| entry.id == id);
        let open_tab = entry.and_then(SavedRequestEntry::open_history_tab_id);
        let expected_revision = if open_tab.is_some() {
            None
        } else {
            Some(
                entry
                    .and_then(|entry| entry.revision.clone())
                    .unwrap_or_default(),
            )
        };
        let (list, source_id) = match self.list {
            RequestList::Search => self.list.source(id),
            list => (list, id),
        };
        let source_id = if open_tab.is_some() {
            source_id.strip_prefix("open:").unwrap_or(source_id)
        } else {
            source_id
        };
        (list, source_id, open_tab, expected_revision)
    }

    fn restore(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let (list, source_id, open_tab, expected_revision) = self.entry_target(id);
        match self.workspace.update(cx, |workspace, cx| {
            workspace.restore_saved_request(
                list,
                source_id,
                open_tab,
                expected_revision.as_deref(),
                window,
                cx,
            )
        }) {
            Ok(Ok(started)) => self.set_restore_status(started, None, cx),
            Ok(Err(error)) => self.set_restore_status(false, Some(error), cx),
            Err(error) => self.set_restore_status(false, Some(error.to_string()), cx),
        }
    }

    fn delete(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(DeleteConfirmation::Single {
            id: confirm_id,
            revision: confirmed_revision,
        }) = self.confirm_delete.as_ref()
        else {
            return;
        };
        let (list, source_id, open_tab, expected_revision) = self.entry_target(id);
        let entry_present = self.entries.iter().any(|entry| entry.id == *id);
        if confirm_id != id
            || open_tab.is_some()
            || !entry_present
            || expected_revision.as_deref() != Some(confirmed_revision.as_ref())
        {
            self.confirm_delete = None;
            self.error = Some(
                "This saved request changed before deletion was confirmed. Check the updated entry and try again."
                    .into(),
            );
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        let confirmed_revision = confirmed_revision.clone();
        self.deleting = true;
        self.error = None;
        self.focus.focus(window, cx);
        let result = self.workspace.update(cx, |workspace, _| {
            workspace.delete_saved_request(
                list,
                id.clone(),
                source_id,
                open_tab,
                Some(confirmed_revision.as_ref()),
            )
        });
        if let Err(error) = result
            .map_err(|error| error.to_string())
            .and_then(|res| res)
        {
            self.deleting = false;
            self.error = Some(error.into());
        }
        cx.notify();
    }

    fn request_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() || !self.has_clearable_entries() {
            return;
        }
        self.confirm_delete = Some(DeleteConfirmation::Clear);
        self.error = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() || !matches!(self.confirm_delete, Some(DeleteConfirmation::Clear)) {
            return;
        }
        if !self.has_clearable_entries() {
            self.confirm_delete = None;
            self.error = None;
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        self.deleting = true;
        self.error = None;
        self.focus.focus(window, cx);
        let result = self
            .workspace
            .update(cx, |workspace, _| workspace.clear_saved_requests(self.list));
        if let Err(error) = result
            .map_err(|error| error.to_string())
            .and_then(|res| res)
        {
            self.deleting = false;
            self.error = Some(error.into());
        }
        cx.notify();
    }

    fn toggle_preview(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if self.expanded.remove(id).is_none() {
            let (list, source_id, open_tab, expected_revision) = self.entry_target(id);
            let search_id = (self.list == RequestList::Search)
                .then_some(self.last_search_id)
                .flatten();
            let revision = self
                .entries
                .iter()
                .find(|entry| entry.id == *id)
                .and_then(|entry| entry.revision.clone());
            let preview = self
                .workspace
                .read_with(cx, |workspace, cx| {
                    workspace.preview_saved_request(
                        list,
                        source_id,
                        open_tab,
                        expected_revision.as_deref(),
                        search_id,
                        cx,
                    )
                })
                .map_err(|error| error.to_string())
                .and_then(|result| result)
                .map(|preview| ExpandedRequest::new(preview, window, cx))
                .map_err(SharedString::from);
            self.expanded.insert(id.clone(), (revision, preview));
        }
        cx.notify();
    }

    fn row(&self, entry: &SavedRequestEntry, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = entry.id.clone();
        let row_id = id.clone();
        let restore_id = id.clone();
        let delete_id = id.clone();
        let delete_revision = entry.revision.clone().unwrap_or_default();
        let preview_id = id.clone();
        let preview = self.expanded.get(&id).map(|(_, preview)| preview);
        let expanded = preview.is_some();
        let disclosure_icon = if expanded {
            include_bytes!("../../../assets/icons/chevron-down.svg").as_slice()
        } else {
            include_bytes!("../../../assets/icons/chevron-right.svg").as_slice()
        };
        let confirming = matches!(
            &self.confirm_delete,
            Some(DeleteConfirmation::Single { id: confirm_id, .. }) if confirm_id == &id
        );
        let busy = self.is_busy() || self.confirm_delete.is_some();
        let open_history_tab = entry.open_history_tab_id().is_some();
        let restore_label = if open_history_tab {
            "Switch to open tab"
        } else {
            "Import request"
        };
        let mono_font = cx.theme().mono_font_family.clone();
        div()
            .id(id)
            .role(Role::ListItem)
            .aria_expanded(expanded)
            .flex()
            .flex_col()
            .gap_2()
            .py_2()
            .border_t_1()
            .border_color(palette::get(cx).border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        action_button("toggle-archive-preview", cx)
                            .with_size(Size::Small)
                            .accessibility_label(if expanded {
                                "Collapse request"
                            } else {
                                "Expand request"
                            })
                            .flex_1()
                            .min_w_0()
                            .px_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .w_full()
                                    .min_w_0()
                                    .child(
                                        Icon::default()
                                            .data(disclosure_icon)
                                            .with_size(Size::XSmall),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_family(mono_font.clone())
                                            .child(entry.method.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(mono_font)
                                            .child(if entry.url.is_empty() {
                                                "Untitled request".into()
                                            } else {
                                                entry.url.clone()
                                            }),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_preview(&preview_id, window, cx)
                            })),
                    )
                    .when(self.list != RequestList::Archive, |row| {
                        let foreground = palette::get(cx).foreground;
                        row.child(div().flex_none().size_6().when(
                            entry.archive_id().is_some(),
                            |slot| {
                                slot.flex().items_center().justify_center().child(
                                    div()
                                        .id("saved-item-archive-indicator")
                                        .size_6()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .tooltip(|window, cx| {
                                            Tooltip::new("In archive").build(window, cx)
                                        })
                                        .child(archive_icon(rems(0.875), foreground))
                                        .track_unfocused_cursor(),
                                )
                            },
                        ))
                    })
                    .child(div().flex_none().size_6().when_some(
                        entry.open_tab,
                        |status, (tab, color)| {
                            status.child(
                                action_button("currently-open", cx)
                                    .with_size(Size::Small)
                                    .size_6()
                                    .p_0()
                                    .accessibility_label("Switch to open tab")
                                    .tooltip("Switch to open tab")
                                    .child(
                                        Icon::default()
                                            .data(include_bytes!(
                                                "../../../assets/icons/local-changes.svg"
                                            ))
                                            .with_size(Size::Large)
                                            .text_color(color),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let _ = this.workspace.update(cx, |workspace, cx| {
                                            workspace.focus_saved_request_tab(tab, window, cx);
                                        });
                                    })),
                            )
                        },
                    ))
                    .child(
                        action_button("restore-request", cx)
                            .with_size(Size::Small)
                            .accessibility_label(restore_label)
                            .tooltip(restore_label)
                            .icon(
                                Icon::default()
                                    .data(include_bytes!("../../../assets/icons/import.svg")),
                            )
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.restore(&restore_id, window, cx)
                            })),
                    )
                    .when(self.list != RequestList::Search, |actions| {
                        actions.child(
                            action_button("delete-request", cx)
                                .with_size(Size::Small)
                                .accessibility_label("Delete saved request")
                                .tooltip(if open_history_tab {
                                    "Close the tab before deleting it from history"
                                } else {
                                    "Delete saved request"
                                })
                                .disabled(busy || open_history_tab)
                                .icon(
                                    Icon::default()
                                        .data(include_bytes!("../../../assets/icons/delete.svg")),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_delete = Some(DeleteConfirmation::Single {
                                        id: delete_id.clone(),
                                        revision: delete_revision.clone(),
                                    });
                                    this.error = None;
                                    this.focus.focus(window, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child({
                let resolved_tags: Vec<(SharedString, SharedString)> = {
                    let catalog = self.tag_catalog.read(cx);
                    entry
                        .tags
                        .iter()
                        .map(|tag| {
                            let color = catalog
                                .color_for(&tag.name)
                                .unwrap_or_else(|| tag.color.clone());
                            (tag.name.clone(), color)
                        })
                        .collect()
                };
                let title = match self.list {
                    RequestList::Search | RequestList::Archive => {
                        entry.name.clone().or_else(|| Some("Request".into()))
                    }
                    RequestList::History => entry.name.clone(),
                };
                div()
                    .pl_6()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(title.is_some() || !resolved_tags.is_empty(), |meta| {
                        meta.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(palette::get(cx).foreground)
                                        .when_some(title.clone(), |line, title| line.child(title)),
                                )
                                .when(!resolved_tags.is_empty(), |line| {
                                    line.child(
                                        div()
                                            .flex_none()
                                            .max_w(relative(0.6))
                                            .flex()
                                            .flex_wrap()
                                            .justify_end()
                                            .items_center()
                                            .gap_1()
                                            .children(resolved_tags.into_iter().enumerate().map(
                                                |(idx, (name, color))| {
                                                    let tag_name = name.clone();
                                                    clickable_tag_chip_badge(
                                                        ElementId::Name(SharedString::from(
                                                            format!("saved-tag-{row_id}-{idx}"),
                                                        )),
                                                        name,
                                                        &color,
                                                        cx.listener(move |this, _, window, cx| {
                                                            this.open_tag_view(
                                                                tag_name.clone(),
                                                                window,
                                                                cx,
                                                            )
                                                        }),
                                                        cx,
                                                    )
                                                },
                                            )),
                                    )
                                }),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(entry.dates.label()),
                    )
            })
            .when_some(preview, |row, preview| match preview {
                Ok(view) => row.child(view.render(cx)),
                Err(error) => row.child(
                    div()
                        .pl_7()
                        .text_color(cx.theme().danger)
                        .child(error.clone()),
                ),
            })
            .when(confirming, |row| {
                let id = entry.id.clone();
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(div().flex_1().child("Permanently delete this request?"))
                        .child(
                            action_button("cancel-delete", cx)
                                .with_size(Size::Small)
                                .disabled(self.deleting)
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_confirmation(window, cx)
                                })),
                        )
                        .child(
                            Button::new("confirm-delete")
                                .danger()
                                .cursor_pointer()
                                .with_size(Size::Small)
                                .disabled(self.deleting)
                                .label(if self.deleting {
                                    "Deleting…"
                                } else {
                                    "Delete"
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.delete(&id, window, cx)
                                })),
                        ),
                )
            })
    }
}

impl Focusable for SavedRequestsPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SavedRequestsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let palette = palette::get(cx);
        let muted = cx.theme().muted_foreground;
        let show_clear = self.list != RequestList::Search && !self.entries.is_empty();
        let has_clearable = self.has_clearable_entries();
        let busy = self.is_busy() || self.confirm_delete.is_some();
        let confirming_clear = matches!(self.confirm_delete, Some(DeleteConfirmation::Clear));
        let clear_message = match self.list {
            RequestList::Archive => "Permanently clear all archived requests?",
            RequestList::History => {
                if self.entries.iter().any(SavedRequestEntry::kept_on_clear) {
                    "Permanently clear saved history? Requests open in a tab, in any window, are kept."
                } else {
                    "Permanently clear all request history?"
                }
            }
            RequestList::Search => "",
        };
        let pane = div()
            .id(self.list.key())
            .role(Role::Dialog)
            .aria_label(self.list.title())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    if !this.deleting && this.confirm_delete.is_some() {
                        this.cancel_confirmation(window, cx);
                    } else {
                        this.close(window, cx);
                    }
                }
            }))
            .flex()
            .flex_col()
            .gap_3()
            .w(rems(42.))
            .max_w(viewport.width * 0.9)
            .max_h(viewport.height * 0.85)
            .min_h_0()
            .p_4()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(palette.background)
            .text_color(palette.foreground)
            .text_sm()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().font_semibold().child(self.list.title()))
                            .when(show_clear, |header| {
                                header.child(
                                    action_button("clear-saved-requests", cx)
                                        .with_size(Size::Small)
                                        .border_1()
                                        .border_color(cx.theme().border)
                                        .label("Clear")
                                        .accessibility_label(self.list.clear_accessibility_label())
                                        .when(!has_clearable, |button| {
                                            button
                                                .tooltip("Close open tabs before clearing history")
                                        })
                                        .disabled(busy || !has_clearable)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.request_clear(window, cx)
                                        })),
                                )
                            }),
                    )
                    .child(
                        action_button("close-archive", cx)
                            .with_size(Size::Small)
                            .disabled(self.deleting)
                            .accessibility_label("Close saved requests")
                            .icon(
                                Icon::default()
                                    .data(include_bytes!("../../../assets/icons/close.svg")),
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    ),
            )
            .when(confirming_clear, |pane| {
                pane.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(palette.border)
                        .child(div().flex_1().child(clear_message))
                        .child(
                            action_button("cancel-clear", cx)
                                .with_size(Size::Small)
                                .disabled(self.deleting)
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_confirmation(window, cx)
                                })),
                        )
                        .child(
                            Button::new("confirm-clear")
                                .danger()
                                .cursor_pointer()
                                .with_size(Size::Small)
                                .disabled(self.deleting)
                                .label(if self.deleting {
                                    "Clearing…"
                                } else {
                                    "Clear"
                                })
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.clear(window, cx)),
                                ),
                        ),
                )
            })
            .when_some(self.search.as_ref(), |pane, search| {
                pane.child(search.render(window, cx)).child(
                    div().flex().flex_none().justify_end().child(
                        action_button("run-request-search", cx)
                            .with_size(Size::Small)
                            .border_1()
                            .border_color(cx.theme().border)
                            .label("Search")
                            .icon(
                                Icon::default()
                                    .data(include_bytes!("../../../assets/icons/search.svg")),
                            )
                            .disabled(self.is_busy() || self.confirm_delete.is_some())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.run_search(window, cx)),
                            ),
                    ),
                )
            })
            .when_some(self.error.clone(), |pane, error| {
                pane.child(div().text_color(cx.theme().danger).child(error))
            })
            .when(self.pending_search.is_some(), |pane| {
                pane.child(div().text_color(muted).child("Searching…"))
            })
            .when(
                self.entries.is_empty() && self.error.is_none() && self.search.is_none(),
                |pane| pane.child(div().text_color(muted).child(self.list.empty_message())),
            )
            .when(
                self.searched
                    && self.pending_search.is_none()
                    && (self.error.is_none() || !self.entries.is_empty()),
                |pane| pane.child(self.result_summary(cx)),
            )
            .when(self.restoring, |pane| {
                pane.child(div().text_color(muted).child("Restoring request…"))
            })
            .when(!self.entries.is_empty() && self.results_expanded, |pane| {
                pane.child(
                    div()
                        .relative()
                        .min_h_0()
                        .child(
                            div()
                                .id("saved-request-list")
                                .role(Role::List)
                                .min_h_0()
                                .max_h(
                                    viewport.height
                                        * if self
                                            .search
                                            .as_ref()
                                            .is_some_and(RequestSearch::is_expanded)
                                        {
                                            0.28
                                        } else {
                                            0.62
                                        },
                                )
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .pr_3()
                                .children(self.entries.iter().map(|entry| self.row(entry, cx))),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
            })
            .focus_trap("saved-requests-focus-trap", &self.focus);
        modal_overlay("saved-requests-backdrop", pane, window, cx)
    }
}

pub(super) struct ArchiveConfirmDialog {
    tab_id: u32,
    archive_id: SharedString,
    expected_revision: Option<SharedString>,
    request_name: SharedString,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
}

impl ArchiveConfirmDialog {
    pub(super) fn new(
        tab_id: u32,
        archive_id: SharedString,
        expected_revision: Option<SharedString>,
        request_name: SharedString,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            tab_id,
            archive_id,
            expected_revision,
            request_name,
            workspace,
            focus: cx.focus_handle(),
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.close_archive_confirm(window, cx)
        });
    }

    fn confirm(&mut self, overwrite: bool, window: &mut Window, cx: &mut Context<Self>) {
        let replace_target =
            overwrite.then(|| (self.archive_id.clone(), self.expected_revision.clone()));
        let tab_id = self.tab_id;
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.confirm_archive_tab(tab_id, replace_target, window, cx)
        });
    }
}

impl Focusable for ArchiveConfirmDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ArchiveConfirmDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let palette = palette::get(cx);
        let ghost_button = ButtonCustomVariant::new(cx)
            .hover(palette.hover)
            .active(palette.active);
        let dialog = div()
            .id("archive-confirm-dialog")
            .role(Role::Dialog)
            .aria_label("Archive restored request")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.cancel(window, cx);
                }
            }))
            .flex()
            .flex_col()
            .gap_3()
            .w(rems(28.))
            .max_w(viewport.width * 0.9)
            .p_4()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(palette.background)
            .text_color(palette.foreground)
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().font_semibold().child("Archive restored request?"))
                    .child(
                        Button::new("close-archive-confirm")
                            .custom(ghost_button.clone())
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .accessibility_label("Cancel archiving")
                            .icon(
                                Icon::default()
                                    .data(include_bytes!("../../../assets/icons/close.svg")),
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    ),
            )
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!(
                        "“{}” was restored from the archive. Overwrite the previous archive entry or add a new entry?",
                        self.request_name
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("archive-confirm-cancel")
                            .custom(ghost_button.clone())
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        Button::new("archive-confirm-add-new")
                            .custom(ghost_button)
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .border_1()
                            .border_color(cx.theme().border)
                            .label("Add new entry")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm(false, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("archive-confirm-overwrite")
                            .primary()
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .label("Overwrite previous")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm(true, window, cx)),
                            ),
                    ),
            )
            .focus_trap("archive-confirm-focus-trap", &self.focus);
        modal_overlay("archive-confirm-backdrop", dialog, window, cx)
    }
}
