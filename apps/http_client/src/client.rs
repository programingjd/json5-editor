use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui_kit::base::{
    MotionStatus, StyledExt as _, TextSelection, TextSelectionHandle, TextSelectionRegistration,
    TextSelectionRun, Transition,
    input::{Copy, Enter, InputEvent, InputPreparation},
    transition_with_status,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, Size,
    button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants as _},
    input::{Editor, EditorState, HistoryReplay, Input, InputState, Textarea, TextareaState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    popover::Popover,
    scroll::ScrollableElement as _,
    toolbar::Toolbar,
    tooltip::Tooltip,
};
use gpui_kit::{
    Along, Anchor, Animation, AnimationExt as _, AnyElement, App, AppContext as _, Axis, BorderStyle,
    Bounds, ClipboardItem, Context, Corners, CursorStyle, DispatchPhase, Div, DragMoveEvent, Edges,
    Element, ElementId, EmptyView, Entity, FocusHandle, Focusable as _, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding,
    KeyDownEvent, LayoutId, MouseButton, MouseMoveEvent, MouseUpEvent, PaintQuad,
    ParentElement as _, Pixels, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, TextLayout,
    TextStyleRefinement, Transformation, WeakEntity, Window, accesskit::Role, canvas, deferred, div,
    percentage, prelude::FluentBuilder as _, px, relative, rems, transparent_black,
};
use js_sys::Function;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;

use crate::{
    DETAIL_PANE_MAX_WIDTH_REMS,
    archive::{
        RequestDates, RequestList, SavedRequestEntry, SavedRequestPreview, SavedRequestsPane,
    },
    body_toolbar::BodyAction,
    buttons::{
        action_button, checked_menu_item, field_button, field_button_icon, field_button_label,
        small_icon,
    },
    palette,
    query::url_with_default_scheme,
    request_defaults::{
        RequestDefaults, RequestDefaultsDialog, SettingInheritance, convert_json_control,
        request_settings_controls, set_timeout_input, timeout_input, timeout_seconds,
    },
    request_fields::{RequestFields, SavedHeaders},
    response_headers::ResponseHeaders,
    search_panel::EditorSearchPanel,
    timeline_foregrounds,
    tree_sitter_highlighter::{ParseSnapshot, SyntaxEditHandler, TreeSitterHighlighter},
    workspace_tab_foreground,
    workspace_tabs::{
        NEW_TAB_WIDTH, RenameTab, TAB_GAP, TAB_STRIP_PADDING, TabColor, TabSlot, default_tab_name,
        duplicate_tab_name, visible_tab_slots,
    },
};

const RESPONSE_TABS: &[&str] = &["Response", "Headers", "Cookies", "Timeline"];
const DEFAULT_REQUEST_FRACTION: f32 = 0.515;
const MIN_PANE_FRACTION: f32 = 0.2;
const STACKED_PANES_BREAKPOINT: Pixels = px(700.);
const PANE_SPACING_REMS: f32 = 0.5;
const REQUEST_PANE_CONTEXT: &str = "HttpRequestPane";
const TIMELINE_CONTEXT: &str = "ResponseTimeline";

gpui_kit::actions!(http_client, [SendRequest]);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-enter", SendRequest, Some(REQUEST_PANE_CONTEXT)),
        // Match at input depth too so the editor's secondary Enter binding cannot win.
        KeyBinding::new("ctrl-enter", SendRequest, Some("HttpRequestPane > Input")),
        KeyBinding::new("ctrl-c", Copy, Some(TIMELINE_CONTEXT)),
        KeyBinding::new("cmd-c", Copy, Some(TIMELINE_CONTEXT)),
    ]);
}

struct PaneResize(Axis);

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneLayout {
    Automatic,
    SideBySide,
    Stacked,
}

impl PaneLayout {
    const OPTIONS: [Self; 3] = [Self::Automatic, Self::SideBySide, Self::Stacked];

    fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::SideBySide => "Side by side",
            Self::Stacked => "Stacked",
        }
    }

    fn axis(self, width: Pixels) -> Axis {
        match self {
            Self::Automatic if width < STACKED_PANES_BREAKPOINT => Axis::Vertical,
            Self::Stacked => Axis::Vertical,
            Self::Automatic | Self::SideBySide => Axis::Horizontal,
        }
    }
}

fn pane_resize_delta(axis: Axis, key: &str) -> Option<f32> {
    match (axis, key) {
        (Axis::Horizontal, "left") | (Axis::Vertical, "up") => Some(-0.025),
        (Axis::Horizontal, "right") | (Axis::Vertical, "down") => Some(0.025),
        _ => None,
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RequestTab {
    Params,
    Body,
    Headers,
    Settings,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum BodyFormat {
    Json,
    UrlEncoded,
    MultiPart,
    Text,
    Binary,
    NoBody,
}

impl BodyFormat {
    const OPTIONS: [Self; 6] = [
        Self::Json,
        Self::UrlEncoded,
        Self::MultiPart,
        Self::Text,
        Self::Binary,
        Self::NoBody,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::UrlEncoded => "Url Encoded",
            Self::MultiPart => "Multi-Part",
            Self::Text => "Text",
            Self::Binary => "Binary",
            Self::NoBody => "No Body",
        }
    }

    fn content_type(self) -> Option<&'static str> {
        match self {
            Self::Json => Some("application/json"),
            Self::UrlEncoded => Some("application/x-www-form-urlencoded"),
            Self::MultiPart => Some("multipart/form-data"),
            Self::Text => Some("text/plain"),
            Self::Binary => Some("application/octet-stream"),
            Self::NoBody => None,
        }
    }
}

#[derive(Default, Deserialize)]
pub(super) struct Preview {
    url: String,
    headers: String,
    response: Option<Response>,
}

pub(super) struct ClientCallbacks {
    pub(super) send: Function,
    pub(super) queue_edit: Function,
    pub(super) load_request: Function,
    pub(super) pick_binary: Function,
    pub(super) clear_binary: Function,
    pub(super) download_response: Function,
    pub(super) body_action: Function,
    pub(super) close_tab: Function,
    pub(super) archive_tab: Function,
    pub(super) duplicate_tab: Function,
    pub(super) list_saved_requests: Function,
    pub(super) restore_saved_request: Function,
    pub(super) delete_saved_request: Function,
    pub(super) preview_saved_request: Function,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Request {
    method: HttpMethod,
    url: String,
    headers: String,
    body_format: BodyFormat,
    timeout_ms: u64,
    follow_redirects: bool,
    #[serde(default)]
    convert_json_on_send: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl HttpMethod {
    const OPTIONS: [Self; 7] = [
        Self::Get,
        Self::Post,
        Self::Put,
        Self::Patch,
        Self::Delete,
        Self::Head,
        Self::Options,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
        }
    }
}

#[cfg(test)]
#[test]
fn archived_request_preserves_the_http_method() {
    for method in HttpMethod::OPTIONS {
        let json = serde_json::json!({
            "method": method.label(),
            "url": "https://example.com/",
            "headers": "",
            "body_format": "no_body",
            "timeout_ms": 0,
            "follow_redirects": true,
        });
        let request: Request = serde_json::from_value(json).unwrap();
        assert_eq!(request.method, method);
        assert_eq!(
            serde_json::to_value(request).unwrap()["method"],
            method.label()
        );
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct ArchivedRequest {
    #[serde(flatten)]
    request: Request,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<SharedString>,
    #[serde(flatten)]
    dates: RequestDates,
}

enum RequestSource {
    Preview(Preview),
    Archive {
        request: Request,
        text: String,
        dates: RequestDates,
    },
    Session(SavedRequest),
}

#[derive(Deserialize, Serialize)]
struct SavedRequest {
    #[serde(flatten)]
    dates: RequestDates,
    method: HttpMethod,
    url: String,
    headers: SavedHeaders,
    body_format: BodyFormat,
    timeout_seconds: Option<u32>,
    timeout_inherited: bool,
    follow_redirects: bool,
    follow_redirects_inherited: bool,
    #[serde(default)]
    convert_json_on_send: Option<bool>,
    url_encoded: String,
    multipart: String,
    text: String,
    selected_panel: RequestTab,
}

#[derive(Deserialize, Serialize)]
pub(super) struct SavedTab {
    id: u32,
    name: Option<SharedString>,
    color: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archive_id: Option<SharedString>,
    request: SavedRequest,
    // JS retains the source while the editor is still preparing the document.
    #[serde(skip_deserializing)]
    json_body: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct OpenTabs {
    active_tab: u32,
    #[serde(default)]
    next_tab_color: Option<usize>,
    #[serde(default)]
    next_tab_id: Option<u32>,
    tabs: Vec<SavedTab>,
}

impl OpenTabs {
    fn next_tab_color(&self) -> TabColor {
        if let Some(index) = self.next_tab_color {
            return TabColor::sequence(index);
        }
        self.tabs
            .iter()
            .max_by_key(|tab| tab.id)
            .map_or(TabColor::sequence(0), |tab| {
                TabColor::sequence(tab.color).next()
            })
    }
}

#[cfg(test)]
#[test]
fn saved_tab_color_cursor_is_optional_and_round_trips() {
    let mut saved: OpenTabs = serde_json::from_str(r#"{"active_tab":0,"tabs":[]}"#).unwrap();
    assert_eq!(saved.next_tab_color(), TabColor::sequence(0));
    saved.next_tab_color = Some(7);
    let restored: OpenTabs = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    assert_eq!(restored.next_tab_color(), TabColor::sequence(7));
}

fn next_open_tab_id(active_tab: u32, ids: impl IntoIterator<Item = u32>) -> Option<u32> {
    let mut seen = std::collections::HashSet::new();
    let mut max = 0;
    for id in ids {
        if id >= u32::MAX - 1 || !seen.insert(id) {
            return None;
        }
        max = max.max(id);
    }
    seen.contains(&active_tab).then_some(max + 1)
}

#[cfg(test)]
#[test]
fn restored_tabs_allocate_after_the_largest_id_and_require_a_valid_selection() {
    assert_eq!(next_open_tab_id(2, [7, 2, 4]), Some(8));
    assert_eq!(next_open_tab_id(3, [7, 2, 4]), None);
    assert_eq!(next_open_tab_id(2, [7, 2, 7]), None);
    assert_eq!(next_open_tab_id(0, []), None);
    assert_eq!(next_open_tab_id(u32::MAX, [u32::MAX]), None);
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResponseFormat {
    #[default]
    Json,
    Text,
    Binary,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TimelineSide {
    Request,
    Response,
}

#[derive(Deserialize)]
pub(super) struct TimelineEvent {
    label: String,
    elapsed_ms: f64,
    side: TimelineSide,
}

#[derive(Clone)]
struct TimelineCellSelection {
    handle: TextSelectionHandle,
    fallback: SharedString,
    last_run: Rc<RefCell<Option<TextSelectionRun>>>,
}

impl TimelineCellSelection {
    fn new(text: impl Into<SharedString>, focus: &FocusHandle, cx: &mut App) -> Self {
        let fallback: SharedString = text.into();
        let handle = TextSelectionHandle::new(fallback.to_string(), cx);
        let focus = focus.clone();
        handle.focus_with(move |window, cx| focus.focus(window, cx), cx);
        Self {
            handle,
            fallback,
            last_run: Rc::new(RefCell::new(None)),
        }
    }

    fn selected_text(&self, cx: &mut App) -> Option<String> {
        self.handle.snapshot(cx)?;
        let text = if let Some(run) = self.last_run.borrow().clone() {
            let projection = self.handle.update_runs(std::slice::from_ref(&run), cx);
            let range = projection.ranges().first()?.as_ref()?;
            run.text().get(range.clone())?.to_owned()
        } else {
            self.fallback.to_string()
        };
        (!text.is_empty()).then_some(text)
    }
}

fn paint_selection_quads(
    layout: &TextLayout,
    range: Range<usize>,
    color: Hsla,
    window: &mut Window,
) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    let bounds = layout.bounds();
    let line_height = layout.line_height();
    let quads = if start.y == end.y {
        vec![Bounds::from_corners(
            start,
            Point::new(end.x, end.y + line_height),
        )]
    } else {
        let mut quads = vec![Bounds::from_corners(
            start,
            Point::new(bounds.right(), start.y + line_height),
        )];
        if end.y > start.y + line_height {
            quads.push(Bounds::from_corners(
                Point::new(bounds.left(), start.y + line_height),
                Point::new(bounds.right(), end.y),
            ));
        }
        quads.push(Bounds::from_corners(
            Point::new(bounds.left(), end.y),
            Point::new(end.x, end.y + line_height),
        ));
        quads
    };
    for bounds in quads {
        window.paint_quad(PaintQuad {
            bounds,
            background: color.into(),
            corner_radii: Corners::default(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::default(),
        });
    }
}

struct TimelineCell {
    id: ElementId,
    cell: TimelineCellSelection,
    styled_text: StyledText,
    document_order: u64,
    selection_color: Hsla,
}

impl IntoElement for TimelineCell {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TimelineCell {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.styled_text
            .request_layout(global_id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled_text
            .prepaint(global_id, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_document_order(self.document_order)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(&self.cell.handle, window, cx);
        self.cell.handle.register(registration, window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled_text.layout().clone();
        let run = TextSelectionRun::new(self.cell.fallback.clone(), layout.clone(), bounds)
            .with_document_order(self.document_order);
        *self.cell.last_run.borrow_mut() = Some(run.clone());
        let selected_text_before = TextSelection::selected_text(window, cx);
        let projection = self.cell.handle.update_runs(&[run], cx);
        if selected_text_before != TextSelection::selected_text(window, cx) {
            window.refresh();
        }
        for range in projection.ranges().iter().flatten().cloned() {
            paint_selection_quads(&layout, range, self.selection_color, window);
        }
        self.styled_text.paint(
            global_id,
            inspector_id,
            bounds,
            &mut (),
            &mut (),
            window,
            cx,
        );
    }
}

struct TimelineRowHandles {
    label: TimelineCellSelection,
    time: TimelineCellSelection,
    cumulative: TimelineCellSelection,
}

impl TimelineRowHandles {
    fn new(label: &str, time: &str, cumulative: &str, focus: &FocusHandle, cx: &mut App) -> Self {
        let [label, time, cumulative] = [label, time, cumulative]
            .map(|text| TimelineCellSelection::new(text.to_owned(), focus, cx));
        Self {
            label,
            time,
            cumulative,
        }
    }

    fn cell(
        id: impl Into<ElementId>,
        cell: &TimelineCellSelection,
        order: u64,
        cx: &App,
    ) -> TimelineCell {
        TimelineCell {
            id: id.into(),
            styled_text: StyledText::new(cell.fallback.clone()),
            cell: cell.clone(),
            document_order: order,
            selection_color: cx.theme().selection,
        }
    }

    fn selected_row_text(&self, cx: &mut App) -> Option<String> {
        let cells = [&self.label, &self.time, &self.cumulative]
            .into_iter()
            .filter_map(|cell| cell.selected_text(cx))
            .collect::<Vec<_>>();
        (!cells.is_empty()).then(|| cells.join("\t"))
    }
}

struct TimelineRowData {
    side: TimelineSide,
    handles: TimelineRowHandles,
}

struct ResponseTimeline {
    focus: FocusHandle,
    scroll: ScrollHandle,
    header: TimelineRowHandles,
    rows: Vec<TimelineRowData>,
    total: Option<TimelineRowHandles>,
}

impl ResponseTimeline {
    fn new(cx: &mut App) -> Self {
        let focus = cx.focus_handle();
        let header =
            TimelineRowHandles::new("Event", "Time (ms)", "Cumulative time (ms)", &focus, cx);
        Self {
            focus,
            scroll: ScrollHandle::new(),
            header,
            rows: Vec::new(),
            total: None,
        }
    }

    fn set_events(
        &mut self,
        events: &[TimelineEvent],
        reset_scroll: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.clear_selection_if_focused(window, cx);
        let mut previous = 0.0;
        let mut total = 0.0;
        self.rows = events
            .iter()
            .map(|event| {
                let delta = (event.elapsed_ms - previous).max(0.0);
                previous = event.elapsed_ms;
                total += delta;
                let time = format!("{delta:.2}");
                let cumulative = format!("{:.2}", event.elapsed_ms);
                let handles =
                    TimelineRowHandles::new(&event.label, &time, &cumulative, &self.focus, cx);
                TimelineRowData {
                    side: event.side,
                    handles,
                }
            })
            .collect();
        self.total = (!events.is_empty()).then(|| {
            let time = format!("{total:.2}");
            let cumulative = format!("{previous:.2}");
            TimelineRowHandles::new("Total", &time, &cumulative, &self.focus, cx)
        });
        if reset_scroll {
            self.scroll.set_offset(Point::default());
        }
    }

    fn selected_text(&self, window: &mut Window, cx: &mut App) -> String {
        if !self.focus.is_focused(window) {
            return String::new();
        }
        std::iter::once(&self.header)
            .chain(self.rows.iter().map(|row| &row.handles))
            .chain(self.total.as_ref())
            .filter_map(|row| row.selected_row_text(cx))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn clear_selection_if_focused(&self, window: &mut Window, cx: &mut App) {
        if self.focus.is_focused(window) {
            TextSelection::clear(window, cx);
        }
    }
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    preview: bool,
    status: u16,
    status_text: String,
    https_upgrade_url: Option<String>,
    elapsed_ms: u32,
    bytes: usize,
    headers: Vec<(String, String)>,
    #[serde(default)]
    format: ResponseFormat,
    #[serde(default)]
    timeline: Vec<TimelineEvent>,
}

struct JsonBody {
    editor: Entity<EditorState>,
    search: Entity<EditorSearchPanel>,
    syntax: Rc<RefCell<ParseSnapshot>>,
    preparation: Option<(u32, InputPreparation)>,
    converting: bool,
    error: Option<SharedString>,
}

impl JsonBody {
    fn new(on_edit: Option<SyntaxEditHandler>, window: &mut Window, cx: &mut App) -> Self {
        let editable = on_edit.is_some();
        let syntax = Rc::new(RefCell::new(ParseSnapshot::default()));
        syntax.borrow_mut().prepare_open();
        let snapshot = syntax.clone();
        let font = TextStyleRefinement {
            font_family: Some(cx.theme().mono_font_family.clone()),
            ..Default::default()
        };
        let editor = cx.new(|cx| {
            // A body may be prepared before its tab has painted for the first time.
            let mut state = window
                .with_text_style(Some(font), |window| EditorState::new(window, cx))
                .language("json5")
                .searchable(false)
                .replaceable(editable)
                .soft_wrap(true)
                .indent_guides(false);
            state.set_highlighter_factory(
                Rc::new(move |language| {
                    TreeSitterHighlighter::new(language, snapshot.clone(), on_edit.clone())
                        .map(|highlighter| Box::new(highlighter) as Box<_>)
                }),
                cx,
            );
            state.set_highlighter("json5", cx);
            state.set_gutter_left_padding_em(0.25, cx);
            state.set_gutter_reserved_digits(Some(2), cx);
            state.set_gutter_line_number_font_size(Some(px(11.)), cx);
            state.set_search_match_background(Some(palette::get(cx).search), cx);
            state.set_readonly(!editable, cx);
            state
        });
        let search = EditorSearchPanel::new(&editor, editable, window, cx);
        Self {
            editor,
            search,
            syntax,
            preparation: None,
            converting: false,
            error: None,
        }
    }

    fn install_syntax(
        &self,
        editor: &mut EditorState,
        highlights: &[u32],
        folds: &[u32],
        brackets: &[u32],
        diagnostics: &str,
        cx: &mut Context<EditorState>,
    ) -> Result<(), String> {
        let mut syntax = self.syntax.borrow_mut();
        syntax.install(highlights, folds, brackets, diagnostics, editor.text())?;
        let text = editor.text().clone();
        if let Some(current) = editor.diagnostics_mut() {
            current.reset(&text);
            current.extend(syntax.diagnostics.clone());
        }
        editor.apply_highlighter_fold_candidates(syntax.folds.clone(), cx);
        Ok(())
    }

    fn render(&self, response: bool, loading: bool, cx: &App) -> Editor {
        Editor::new(&self.editor)
            .readonly(response || loading || self.converting)
            .aria_label(if response {
                "Response body"
            } else {
                "Request JSON body"
            })
            .highlight_style_resolver(palette::styles(cx))
            .appearance(false)
            .bordered(false)
            .bg(if response {
                palette::get(cx).toolbar
            } else {
                palette::get(cx).background
            })
            .size_full()
    }
}

#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function prefersReducedMotion() {
    return typeof window !== 'undefined'
        && typeof window.matchMedia === 'function'
        && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}
"#)]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = prefersReducedMotion)]
    fn prefers_reduced_motion() -> bool;
}

const PASTE_SPINNER_TRACK_SVG: &[u8] = br#"<svg width="14" height="14" viewBox="0 0 14 14" fill="none" xmlns="http://www.w3.org/2000/svg"><circle cx="7" cy="7" r="6" stroke="white" stroke-width="2"/></svg>"#;
const PASTE_SPINNER_ARC_SVG: &[u8] = br#"<svg width="14" height="14" viewBox="0 0 14 14" fill="none" xmlns="http://www.w3.org/2000/svg"><path d="M2.757 2.757A6 6 0 0 1 11.243 2.757" stroke="white" stroke-width="2"/></svg>"#;

fn editor_busy_label(editor: &EditorState) -> Option<&'static str> {
    if editor.is_paste_busy() {
        Some("Indenting pasted content")
    } else {
        match editor.history_busy() {
            Some(HistoryReplay::Undo) => Some("Undoing changes"),
            Some(HistoryReplay::Redo) => Some("Redoing changes"),
            None => None,
        }
    }
}

fn editor_busy_spinner(label: &'static str, palette: &palette::Palette, cx: &App) -> AnyElement {
    let track = Icon::default()
        .data(PASTE_SPINNER_TRACK_SVG)
        .with_size(Size::Size(px(14.)))
        .text_color(palette.border);
    let arc = Icon::default()
        .data(PASTE_SPINNER_ARC_SVG)
        .with_size(Size::Size(px(14.)))
        .text_color(palette.ui_foreground);
    let arc = if cx.reduce_motion() || prefers_reduced_motion() {
        arc.into_any_element()
    } else {
        arc.with_animation(
            "request-paste-busy-spinner",
            Animation::new(Duration::from_millis(800)).repeat(),
            |this, delta| this.transform(Transformation::rotate(percentage(delta))),
        )
        .into_any_element()
    };

    div()
        .id("request-paste-busy-status")
        .role(Role::Status)
        .aria_label(label)
        .absolute()
        .top_2()
        .right_5()
        .size_4()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .size(px(14.))
                .child(div().absolute().inset_0().child(track))
                .child(div().absolute().inset_0().child(arc)),
        )
        .into_any_element()
}

pub(super) struct HttpClient {
    dates: RequestDates,
    method: HttpMethod,
    url: Entity<InputState>,
    request: JsonBody,
    body_format: BodyFormat,
    url_encoded_body: Entity<TextareaState>,
    multipart_body: Entity<TextareaState>,
    text_body: Entity<TextareaState>,
    binary_file: Option<(SharedString, SharedString)>,
    binary_focus: FocusHandle,
    binary_drop_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    binary_drag_over: bool,
    pick_binary: Function,
    clear_binary: Function,
    params: Entity<RequestFields>,
    headers: Entity<RequestFields>,
    defaults: RequestDefaults,
    timeout: Entity<InputState>,
    timeout_enabled: bool,
    timeout_inherited: bool,
    follow_redirects: bool,
    follow_redirects_inherited: bool,
    convert_json_on_send: Option<bool>,
    response_body: JsonBody,
    response_headers: Entity<ResponseHeaders>,
    response_text: Entity<TextareaState>,
    download_response: Function,
    body_action: Function,
    response: Option<Response>,
    error_timeline: Vec<TimelineEvent>,
    timeline: ResponseTimeline,
    response_loading: bool,
    request_loading: bool,
    request_tab: RequestTab,
    response_tab: usize,
    request_fraction: f32,
    tab_color: TabColor,
    pane_layout: Entity<PaneLayout>,
    send: Function,
    tab_id: u32,
    pending: bool,
    sent_http_url: Option<String>,
    archiving: bool,
    error: Option<String>,
    _url_subscription: Subscription,
    _timeout_subscription: Subscription,
    _pane_layout_subscription: Subscription,
    _request_paste_subscription: Subscription,
}

impl HttpClient {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        tab_id: u32,
        callbacks: &ClientCallbacks,
        source: RequestSource,
        defaults: &RequestDefaults,
        pane_layout: Entity<PaneLayout>,
        tab_color: TabColor,
    ) -> Self {
        let mut session = None;
        let mut convert_json_on_send = None;
        let restored = !matches!(source, RequestSource::Preview(_));
        let dates = match &source {
            RequestSource::Preview(_) => RequestDates::new_request(),
            RequestSource::Archive { dates, .. } => *dates,
            RequestSource::Session(saved) => saved.dates,
        };
        let (method, url_text, header_text, body_format, timeout_seconds, follow_redirects, text) =
            match source {
                RequestSource::Preview(preview) => {
                    let has_response = preview.response.is_some();
                    (
                        if has_response {
                            HttpMethod::Post
                        } else {
                            HttpMethod::Get
                        },
                        preview.url,
                        preview.headers,
                        if has_response {
                            BodyFormat::Json
                        } else {
                            BodyFormat::NoBody
                        },
                        defaults.timeout_seconds,
                        defaults.follow_redirects,
                        String::new(),
                    )
                }
                RequestSource::Archive { request, text, .. } => {
                    convert_json_on_send = request.convert_json_on_send;
                    (
                        request.method,
                        request.url,
                        request.headers,
                        request.body_format,
                        (request.timeout_ms != 0).then_some((request.timeout_ms / 1000) as u32),
                        request.follow_redirects,
                        text,
                    )
                }
                RequestSource::Session(saved) => {
                    convert_json_on_send = saved.convert_json_on_send;
                    let initial = (
                        saved.method,
                        saved.url.clone(),
                        String::new(),
                        saved.body_format,
                        saved.timeout_seconds,
                        saved.follow_redirects,
                        String::new(),
                    );
                    session = Some(saved);
                    initial
                }
            };
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://")
                .default_value(url_text)
        });
        let params = cx.new(|cx| RequestFields::query(url.clone(), window, cx));
        let drafts_loading = session.is_some();
        let (saved_headers, timeout_inherited, follow_redirects_inherited, request_tab, drafts) =
            session.map_or(
                (None, !restored, !restored, RequestTab::Body, None),
                |saved| {
                    (
                        Some(saved.headers),
                        saved.timeout_inherited,
                        saved.follow_redirects_inherited,
                        saved.selected_panel,
                        Some((saved.url_encoded, saved.multipart, saved.text)),
                    )
                },
            );
        let headers = cx.new(|cx| {
            if let Some(saved) = saved_headers {
                RequestFields::restore_headers(defaults, saved, window, cx)
            } else if restored {
                RequestFields::restored_headers(defaults, &header_text, window, cx)
            } else {
                RequestFields::request_headers(defaults, &header_text, window, cx)
            }
        });
        let timeout = cx.new(|cx| timeout_input(timeout_seconds, window, cx));
        let timeout_subscription = cx.subscribe(&timeout, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) && this.timeout_inherited {
                this.timeout_inherited = false;
                cx.notify();
            }
        });
        let response_headers = cx.new(|cx| ResponseHeaders::new(&[], window, cx));
        let url_subscription = cx.subscribe_in(&url, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Blur) {
                this.normalize_url(window, cx);
            }
        });
        let queue_edit = callbacks.queue_edit.clone();
        let tab = JsValue::from(tab_id);
        let on_edit: SyntaxEditHandler = Rc::new(move |revision, edit, text| {
            let payload = serde_json::json!({
                "revision": revision,
                "edit": {
                    "start": edit.start_byte, "old_end": edit.old_end_byte,
                    "replacement": text.slice(edit.start_byte..edit.new_end_byte).to_string(),
                    "start_row": edit.start_position.row, "start_column": edit.start_position.column,
                    "old_end_row": edit.old_end_position.row, "old_end_column": edit.old_end_position.column,
                    "new_end_row": edit.new_end_position.row, "new_end_column": edit.new_end_position.column,
                },
            });
            let _ = queue_edit.call2(
                &JsValue::UNDEFINED,
                &tab,
                &JsValue::from_str(&payload.to_string()),
            );
        });
        let request = JsonBody::new(Some(on_edit), window, cx);
        let response_body = JsonBody::new(None, window, cx);
        let load_request = callbacks.load_request.clone();
        request.editor.update(cx, |editor, cx| {
            editor.set_readonly(true, cx);
            editor.set_clipboard_paste_handler(move |editor, text| {
                editor.caret_count() == 1
                    && editor.selected_range() == (0..editor.text().len())
                    && text.trim_start().starts_with(['{', '['])
                    && load_request
                        .call2(
                            &JsValue::UNDEFINED,
                            &JsValue::from(tab_id),
                            &JsValue::from_str(text),
                        )
                        .is_ok()
            });
            editor.set_clipboard_paste_transformer(crate::paste_format::json5_paste_transformer);
        });
        let mut was_busy = None;
        let request_paste_subscription = cx.observe(&request.editor, move |_, editor, cx| {
            let busy = editor_busy_label(editor.read(cx));
            if busy != was_busy {
                was_busy = busy;
                cx.notify();
            }
        });
        let archive_body_text = |format| {
            if body_format == format {
                text.as_str()
            } else {
                ""
            }
        };
        let (url_encoded, multipart, plain_text) = drafts.unwrap_or_else(|| {
            (
                archive_body_text(BodyFormat::UrlEncoded).into(),
                archive_body_text(BodyFormat::MultiPart).into(),
                archive_body_text(BodyFormat::Text).into(),
            )
        });
        let response_font = TextStyleRefinement {
            font_family: Some(cx.theme().font_family.clone()),
            ..Default::default()
        };
        let pane_layout_subscription = cx.observe(&pane_layout, |_, _, cx| cx.notify());
        Self {
            method,
            url,
            request,
            body_format,
            url_encoded_body: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("name=value")
                    .default_value(url_encoded)
            }),
            multipart_body: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("name=value")
                    .default_value(multipart)
            }),
            text_body: cx.new(|cx| TextareaState::new(window, cx).default_value(plain_text)),
            binary_file: None,
            binary_focus: cx.focus_handle(),
            binary_drop_bounds: Rc::default(),
            binary_drag_over: false,
            pick_binary: callbacks.pick_binary.clone(),
            clear_binary: callbacks.clear_binary.clone(),
            params,
            headers,
            defaults: defaults.clone(),
            timeout,
            timeout_enabled: timeout_seconds.is_some(),
            timeout_inherited,
            follow_redirects,
            follow_redirects_inherited,
            convert_json_on_send,
            dates,
            response_body,
            response_headers,
            response_text: cx.new(|cx| {
                window.with_text_style(Some(response_font), |window| TextareaState::new(window, cx))
            }),
            download_response: callbacks.download_response.clone(),
            body_action: callbacks.body_action.clone(),
            response: None,
            error_timeline: Vec::new(),
            timeline: ResponseTimeline::new(cx),
            response_loading: false,
            request_loading: !restored || drafts_loading || body_format == BodyFormat::Json,
            request_tab,
            response_tab: 0,
            request_fraction: DEFAULT_REQUEST_FRACTION,
            tab_color,
            pane_layout,
            send: callbacks.send.clone(),
            tab_id,
            pending: false,
            sent_http_url: None,
            archiving: false,
            error: None,
            _url_subscription: url_subscription,
            _timeout_subscription: timeout_subscription,
            _pane_layout_subscription: pane_layout_subscription,
            _request_paste_subscription: request_paste_subscription,
        }
    }

    pub(super) fn apply_defaults(
        &mut self,
        defaults: &RequestDefaults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.defaults = defaults.clone();
        if self.timeout_inherited {
            self.timeout_enabled = defaults.timeout_seconds.is_some();
            set_timeout_input(&self.timeout, defaults.timeout_seconds, window, cx);
        }
        if self.follow_redirects_inherited {
            self.follow_redirects = defaults.follow_redirects;
        }
        self.headers.update(cx, |headers, cx| {
            headers.sync_defaults(defaults, window, cx)
        });
        cx.notify();
    }

    fn toggle_timeout_inheritance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.timeout_inherited {
            self.timeout_inherited = false;
        } else {
            self.timeout_enabled = self.defaults.timeout_seconds.is_some();
            set_timeout_input(&self.timeout, self.defaults.timeout_seconds, window, cx);
            self.timeout_inherited = true;
        }
        cx.notify();
    }

    fn toggle_redirect_inheritance(&mut self, cx: &mut Context<Self>) {
        if self.follow_redirects_inherited {
            self.follow_redirects_inherited = false;
        } else {
            self.follow_redirects = self.defaults.follow_redirects;
            self.follow_redirects_inherited = true;
        }
        cx.notify();
    }

    fn normalize_url(&self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.url.read(cx).value();
        if let Some(url) = url_with_default_scheme(value.trim()) {
            self.url
                .update(cx, |input, cx| input.set_value(url, window, cx));
        }
    }

    fn send_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.send_disabled() {
            return;
        }
        self.normalize_url(window, cx);
        let text_body = self
            .body_textarea()
            .map(|field| field.read(cx).value())
            .unwrap_or_default();
        let request = self.request_snapshot(cx);
        self.sent_http_url = request
            .url
            .get(..7)
            .filter(|scheme| scheme.eq_ignore_ascii_case("http://"))
            .map(|_| request.url.clone());
        let had_error = self.error.is_some();
        self.error = None;
        self.error_timeline.clear();
        self.pending = true;
        let payload = serde_json::to_string(&request).expect("Serialize HTTP request");
        if self
            .send
            .call3(
                &JsValue::UNDEFINED,
                &JsValue::from(self.tab_id),
                &JsValue::from_str(&payload),
                &JsValue::from_str(&text_body),
            )
            .is_err()
        {
            self.pending = false;
            self.sent_http_url = None;
            self.error = Some("Could not send request".into());
        }
        if had_error || self.error.is_some() {
            self.sync_timeline(true, window, cx);
        }
        cx.notify();
    }

    fn request_snapshot(&self, cx: &App) -> Request {
        Request {
            method: self.method,
            url: self.url.read(cx).value().trim().to_owned(),
            headers: self.headers.read(cx).header_text(cx),
            body_format: self.body_format,
            timeout_ms: u64::from(
                timeout_seconds(&self.timeout, self.timeout_enabled, cx).unwrap_or(0),
            ) * 1000,
            follow_redirects: self.follow_redirects,
            convert_json_on_send: Some(self.converts_json_on_send()),
        }
    }

    fn converts_json_on_send(&self) -> bool {
        self.convert_json_on_send
            .unwrap_or(self.defaults.convert_json_on_send)
    }

    fn save_request(&self, cx: &App) -> SavedRequest {
        SavedRequest {
            dates: self.dates,
            method: self.method,
            url: self.url.read(cx).value().to_string(),
            headers: self.headers.read(cx).save_headers(cx),
            body_format: self.body_format,
            timeout_seconds: timeout_seconds(&self.timeout, self.timeout_enabled, cx),
            timeout_inherited: self.timeout_inherited,
            follow_redirects: self.follow_redirects,
            follow_redirects_inherited: self.follow_redirects_inherited,
            convert_json_on_send: self.convert_json_on_send,
            url_encoded: self.url_encoded_body.read(cx).value().to_string(),
            multipart: self.multipart_body.read(cx).value().to_string(),
            text: self.text_body.read(cx).value().to_string(),
            selected_panel: self.request_tab,
        }
    }

    pub(super) fn mark_request_run(&mut self) {
        self.dates.mark_run();
    }

    fn send_disabled(&self) -> bool {
        self.pending
            || self.archiving
            || (self.body_format == BodyFormat::Json
                && (self.request_loading || self.request.converting))
    }

    fn body_textarea(&self) -> Option<&Entity<TextareaState>> {
        match self.body_format {
            BodyFormat::UrlEncoded => Some(&self.url_encoded_body),
            BodyFormat::MultiPart => Some(&self.multipart_body),
            BodyFormat::Text => Some(&self.text_body),
            _ => None,
        }
    }

    pub(super) fn set_binary_file(&mut self, name: String, size: u64, cx: &mut Context<Self>) {
        self.binary_file = Some((name.into(), format_byte_size(size).into()));
        self.binary_drag_over = false;
        cx.notify();
    }

    fn set_binary_drag_over(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.binary_drag_over != active {
            self.binary_drag_over = active;
            cx.notify();
        }
    }

    fn accepts_binary_drop(&self, position: Point<Pixels>, cx: &App) -> bool {
        self.request_tab == RequestTab::Body
            && self.body_format == BodyFormat::Binary
            && !self.response_headers.read(cx).has_modal_open()
            && self
                .binary_drop_bounds
                .get()
                .is_some_and(|bounds| bounds.contains(&position))
    }

    fn accepts_binary_paste(&self, window: &Window, cx: &App) -> bool {
        self.request_tab == RequestTab::Body
            && self.body_format == BodyFormat::Binary
            && !self.response_headers.read(cx).has_modal_open()
            && self.binary_focus.contains_focused(window, cx)
    }

    fn clear_binary_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.binary_file = None;
        self.binary_focus.focus(window, cx);
        let _ = self
            .clear_binary
            .call1(&JsValue::UNDEFINED, &JsValue::from(self.tab_id));
        cx.notify();
    }

    pub(super) fn begin_response(&mut self, cx: &mut Context<Self>) {
        self.pending = true;
        self.response_loading = true;
        cx.notify();
    }

    fn sync_timeline(&mut self, reset_scroll: bool, window: &mut Window, cx: &mut Context<Self>) {
        let events = if self.error.is_some() {
            &self.error_timeline[..]
        } else {
            self.response
                .as_ref()
                .map_or(&[][..], |response| &response.timeline)
        };
        self.timeline.set_events(events, reset_scroll, window, cx);
    }

    pub(super) fn finish_request_error(
        &mut self,
        error: String,
        timeline: Vec<TimelineEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending = false;
        self.response_loading = false;
        self.sent_http_url = None;
        self.error = Some(error);
        self.error_timeline = timeline;
        self.sync_timeline(true, window, cx);
        cx.notify();
    }

    pub(super) fn set_request_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.request_loading == loading {
            return;
        }
        self.request_loading = loading;
        self.request
            .editor
            .update(cx, |editor, cx| editor.set_readonly(loading, cx));
        cx.notify();
    }

    fn body_mut(&mut self, response: bool) -> &mut JsonBody {
        if response {
            &mut self.response_body
        } else {
            &mut self.request
        }
    }

    pub(super) fn prepare_body(&mut self, response: bool, id: u32, view: String, cx: &App) {
        let body = self.body_mut(response);
        let preparation = body.editor.read(cx).prepare_value(SharedString::from(view));
        body.preparation = Some((id, preparation));
    }

    pub(super) fn advance_body_preparation(
        &mut self,
        response: bool,
        id: u32,
        cx: &mut App,
    ) -> i32 {
        let body = self.body_mut(response);
        let Some((_, preparation)) = body
            .preparation
            .as_mut()
            .filter(|(current, _)| *current == id)
        else {
            return -1;
        };
        i32::from(
            body.editor
                .update(cx, |editor, cx| editor.advance_preparation(preparation, cx)),
        )
    }

    pub(super) fn body_preparation_progress(&mut self, response: bool, id: u32) -> Vec<u32> {
        self.body_mut(response)
            .preparation
            .as_ref()
            .filter(|(current, _)| *current == id)
            .map(|(_, preparation)| {
                vec![
                    preparation.processed_bytes() as u32,
                    preparation.text().len() as u32,
                ]
            })
            .unwrap_or_default()
    }

    pub(super) fn cancel_body_preparation(&mut self, response: bool, id: u32) {
        let body = self.body_mut(response);
        if body
            .preparation
            .as_ref()
            .is_some_and(|(current, _)| *current == id)
        {
            body.preparation = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn install_body(
        &mut self,
        response: bool,
        metadata: &str,
        highlights: &[u32],
        folds: &[u32],
        brackets: &[u32],
        diagnostics: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let response_metadata = if response {
            let Ok(metadata) = serde_json::from_str::<Response>(metadata) else {
                return false;
            };
            Some(metadata)
        } else {
            None
        };
        let body = self.body_mut(response);
        let Some((_, preparation)) = body.preparation.take() else {
            return false;
        };
        let installed = body.editor.update(cx, |editor, cx| {
            body.syntax.borrow_mut().installing = true;
            if !editor.set_prepared_value(preparation, window, cx) {
                body.syntax.borrow_mut().installing = false;
                return false;
            }
            body.syntax.borrow_mut().prepare_open();
            body.syntax.borrow_mut().installing = false;
            match body.install_syntax(editor, highlights, folds, brackets, diagnostics, cx) {
                Ok(()) => true,
                Err(error) => {
                    log::error!("Cannot install HTTP body syntax: {error}");
                    false
                }
            }
        });
        if installed && let Some(response) = response_metadata {
            self.finish_response(response, window, cx);
        }
        installed
    }

    pub(super) fn install_non_json_response(
        &mut self,
        metadata: &str,
        body: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Ok(response) = serde_json::from_str::<Response>(metadata) else {
            return false;
        };
        self.response_text
            .update(cx, |text, cx| text.set_value(body, window, cx));
        self.finish_response(response, window, cx);
        true
    }

    fn finish_response(&mut self, response: Response, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sent_url) = self.sent_http_url.take()
            && response.https_upgrade_url.is_some()
            && self.url.read(cx).value().trim() == sent_url
            && let Some((_, remainder)) = sent_url.split_once("://")
        {
            self.url.update(cx, |input, cx| {
                input.replace_all(format!("https://{remainder}"), window, cx)
            });
        }
        self.response_headers.update(cx, |headers, cx| {
            headers.set_headers(&response.headers, window, cx)
        });
        self.response = Some(response);
        self.sync_timeline(true, window, cx);
        self.pending = false;
        self.response_loading = false;
        cx.notify();
    }

    pub(super) fn apply_syntax(
        &self,
        revision: u32,
        highlights: &[u32],
        folds: &[u32],
        brackets: &[u32],
        diagnostics: &str,
        cx: &mut Context<Self>,
    ) {
        let body = &self.request;
        if body.syntax.borrow().revision != revision {
            return;
        }
        body.editor.update(cx, |editor, cx| {
            if let Err(error) =
                body.install_syntax(editor, highlights, folds, brackets, diagnostics, cx)
            {
                log::error!("Cannot install JSON syntax: {error}");
            }
        });
    }

    fn body(&self, response: bool) -> &JsonBody {
        if response {
            &self.response_body
        } else {
            &self.request
        }
    }

    fn run_body_action(
        &mut self,
        response: bool,
        action: BodyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use BodyAction::*;
        let loading = if response {
            self.response_loading
        } else {
            self.request_loading
        };
        let tab = self.tab_id;
        let callback = self.body_action.clone();
        let body = self.body_mut(response);
        if loading || body.converting || (response && action.requires_editing()) {
            return;
        }
        match action {
            Undo | Redo => {
                let focus = body.editor.read(cx).focus_handle(cx);
                focus.focus(window, cx);
                if matches!(action, Undo) {
                    focus.dispatch_action(&gpui_kit::base::input::Undo, window, cx);
                } else {
                    focus.dispatch_action(&gpui_kit::base::input::Redo, window, cx);
                }
            }
            CollapseAll | ExpandAll | CollapseScope | ExpandScope => {
                body.editor.update(cx, |editor, cx| match action {
                    CollapseAll => editor.collapse_all(cx),
                    ExpandAll => editor.expand_all(cx),
                    CollapseScope => editor.collapse_children(cx),
                    ExpandScope => editor.expand_children(cx),
                    _ => unreachable!(),
                });
            }
            Search | Replace => body.search.update(cx, |search, cx| {
                search.open(matches!(action, Replace), window, cx);
            }),
            Repair => {
                body.error = None;
                body.editor.update(cx, |editor, cx| {
                    if !editor.is_editable() {
                        return;
                    }
                    let current = editor.text().to_string();
                    let repaired = crate::json5_repair::repair(&current);
                    if repaired != current {
                        editor.replace_all(repaired, window, cx);
                    }
                    editor.focus(window, cx);
                });
                cx.notify();
            }
            Indent => {
                body.error = None;
                body.editor.update(cx, |editor, cx| {
                    if !editor.is_editable() {
                        return;
                    }
                    let current = editor.text().to_string();
                    let formatted = crate::json5_format::auto_indent(&current, 2);
                    if formatted != current {
                        editor.replace_all(formatted, window, cx);
                    }
                    editor.focus(window, cx);
                });
                cx.notify();
            }
            Open | Revert | Convert | Download => {
                if matches!(action, Convert) && !body.editor.read(cx).is_editable() {
                    return;
                }
                let name = match action {
                    Open => "open",
                    Revert => "revert",
                    Convert => "convert",
                    Download => "download",
                    _ => unreachable!(),
                };
                body.error = None;
                if matches!(action, Convert) {
                    body.converting = true;
                    body.editor
                        .update(cx, |editor, cx| editor.set_readonly(true, cx));
                }
                if callback
                    .call3(
                        &JsValue::UNDEFINED,
                        &JsValue::from(tab),
                        &JsValue::from(response),
                        &JsValue::from_str(name),
                    )
                    .is_err()
                {
                    self.finish_body_action(
                        response,
                        name,
                        0,
                        String::new(),
                        "Could not complete the body action.".into(),
                        window,
                        cx,
                    );
                }
                cx.notify();
            }
        }
    }

    pub(super) fn finish_body_action(
        &mut self,
        response: bool,
        action: &str,
        revision: u32,
        content: String,
        mut error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let body = self.body_mut(response);
        if !response && action == "convert" && body.converting {
            body.converting = false;
            body.editor
                .update(cx, |editor, cx| editor.set_readonly(false, cx));
            if error.is_empty() {
                if body.syntax.borrow().revision == revision {
                    if !(body.editor.read(cx).text().len() == 0 && content.is_empty()) {
                        body.editor
                            .update(cx, |editor, cx| editor.replace_all(content, window, cx));
                    }
                } else {
                    error = "Body changed during conversion. Try again.".into();
                }
            }
        }
        body.error = (!error.is_empty()).then(|| error.into());
        cx.notify();
    }

    fn request_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let send_disabled = self.send_disabled();
        let palette = palette::get(cx);
        let send_color = if send_disabled {
            cx.theme().muted_foreground.opacity(0.5)
        } else {
            palette.foreground
        };
        let owner = cx.weak_entity();
        exchange_header()
            .bg(palette.background)
            .border_1()
            .rounded_sm()
            .border_color(cx.theme().border.opacity(0.65))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                this.send_request(window, cx);
            }))
            .child(
                field_button("http-method", cx)
                    .with_size(Size::XSmall)
                    .px_3()
                    .cursor_pointer()
                    .child(field_button_label(self.method.label(), cx.theme().green))
                    .accessibility_label(format!("HTTP method, {}", self.method.label()))
                    .font_family(cx.theme().mono_font_family.clone())
                    .dropdown_menu(move |menu, _, _| {
                        HttpMethod::OPTIONS.into_iter().fold(menu, |menu, method| {
                            let owner = owner.clone();
                            menu.item(PopupMenuItem::new(method.label()).on_click(
                                move |_, _, cx| {
                                    let _ = owner.update(cx, |this, cx| {
                                        this.method = method;
                                        cx.notify();
                                    });
                                },
                            ))
                        })
                    }),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.url)
                        .with_size(Size::XSmall)
                        .appearance(false)
                        .aria_label("Request URL")
                        .font_family(cx.theme().mono_font_family.clone())
                        .w_full(),
                ),
            )
            .child(
                field_button("send-request", cx)
                    .with_size(Size::Small)
                    .w_auto()
                    .px_3()
                    .disabled(send_disabled)
                    .when(!send_disabled, |button| button.cursor_pointer())
                    .child(field_button_icon(
                        include_bytes!("../../../assets/icons/run.svg"),
                        rems(0.875),
                        send_color,
                        !send_disabled,
                    ))
                    .tooltip_with_action("Send request", &SendRequest, Some(REQUEST_PANE_CONTEXT))
                    .accessibility_label("Send request")
                    .on_click(cx.listener(|this, _, window, cx| this.send_request(window, cx))),
            )
    }

    fn response_status(&self, cx: &App) -> impl IntoElement {
        let text = if self.body_format == BodyFormat::Json && self.request_loading {
            "Preparing request body…".to_owned()
        } else if self.response_loading {
            "Preparing response…".to_owned()
        } else if self.pending {
            "Sending request…".to_owned()
        } else if let Some(error) = &self.error {
            error.clone()
        } else if let Some(response) = &self.response {
            format!(
                "{} {}  •  {} ms  •  {} B",
                response.status, response.status_text, response.elapsed_ms, response.bytes
            )
        } else {
            "No response yet".to_owned()
        };
        exchange_header()
            .gap_3()
            .px_3()
            .font_family(cx.theme().mono_font_family.clone())
            .text_sm()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(self.error.is_some(), |element| {
                        element.text_color(cx.theme().danger)
                    })
                    .child(text),
            )
            .when(
                self.response
                    .as_ref()
                    .is_some_and(|response| response.preview),
                |header| {
                    header.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("Preview"),
                    )
                },
            )
    }

    fn tabs(&self, response: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let id = if response {
            "response-tabs"
        } else {
            "request-tabs"
        };
        div()
            .id(id)
            .role(Role::TabList)
            .flex()
            .items_center()
            .h_9()
            .flex_none()
            .overflow_x_scroll()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(rems(0.125))
                    .px_1()
                    .py(rems(0.125))
                    .map(|row| {
                        if response {
                            row.children(RESPONSE_TABS.iter().enumerate().map(|(index, &label)| {
                                segment_button((id, index), self.response_tab == index, cx)
                                    .label(label)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if this.response_tab != index {
                                            this.timeline.clear_selection_if_focused(window, cx);
                                            this.response_tab = index;
                                            cx.notify();
                                        }
                                    }))
                            }))
                        } else {
                            let request_tab = |id, label, tab| {
                                segment_button(id, self.request_tab == tab, cx)
                                    .label(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_tab = tab;
                                        cx.notify();
                                    }))
                            };
                            row.min_w_full()
                                .justify_between()
                                .gap_4()
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap(rems(0.125))
                                        .child(request_tab(
                                            "request-params",
                                            "Params",
                                            RequestTab::Params,
                                        ))
                                        .child(self.body_dropdown(cx)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap(rems(0.125))
                                        .child(request_tab(
                                            "request-headers",
                                            "Headers",
                                            RequestTab::Headers,
                                        ))
                                        .child(request_tab(
                                            "request-settings",
                                            "Settings",
                                            RequestTab::Settings,
                                        )),
                                )
                        }
                    }),
            )
    }

    fn body_dropdown(&self, cx: &Context<Self>) -> AnyElement {
        let owner = cx.weak_entity();
        let format = self.body_format;
        let selected = self.request_tab == RequestTab::Body;
        let color = if selected {
            cx.theme().tab_active_foreground
        } else {
            palette::get(cx).ui_foreground
        };
        let button = segment_button("request-body", selected, cx)
            .label(format.label())
            .accessibility_label(format!("Request body format, {}", format.label()))
            .child(
                Icon::default()
                    .data(include_bytes!("../../../assets/icons/chevron-down.svg"))
                    .with_size(Size::XSmall)
                    .text_color(color),
            );
        if !selected {
            return button
                .on_click(cx.listener(|this, _, window, cx| {
                    this.request_tab = RequestTab::Body;
                    if this.body_format == BodyFormat::Binary {
                        this.binary_focus.focus(window, cx);
                    }
                    cx.notify();
                }))
                .into_any_element();
        }
        button
            .dropdown_menu(move |menu, _, _| {
                BodyFormat::OPTIONS
                    .into_iter()
                    .fold(menu.with_size(Size::Small), |menu, option| {
                        let owner = owner.clone();
                        let item = checked_menu_item(option.label(), option == format);
                        menu.item(item.on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                if this.body_format != option {
                                    this.body_format = option;
                                    this.binary_drag_over = false;
                                    this.headers.update(cx, |headers, cx| {
                                        headers.set_content_type(option.content_type(), window, cx);
                                    });
                                    if option == BodyFormat::Binary {
                                        let focus = this.binary_focus.clone();
                                        window.on_next_frame(move |window, cx| {
                                            focus.focus(window, cx)
                                        });
                                    }
                                    cx.notify();
                                }
                            });
                        }))
                    })
            })
            .into_any_element()
    }

    fn request_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.request_tab {
            RequestTab::Params => self.params.clone().into_any_element(),
            RequestTab::Headers => div()
                .size_full()
                .max_w(rems(DETAIL_PANE_MAX_WIDTH_REMS))
                .mx_auto()
                .child(self.headers.clone())
                .into_any_element(),
            RequestTab::Settings => self.request_settings(cx).into_any_element(),
            RequestTab::Body => self.request_body_content(cx),
        }
    }

    fn request_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let convert_json = self.converts_json_on_send();
        request_settings_controls(
            &self.timeout,
            self.timeout_enabled,
            self.follow_redirects,
            move |enabled, _, cx| {
                let _ = owner.update(cx, |this, cx| {
                    if this.timeout_enabled != enabled {
                        this.timeout_enabled = enabled;
                        this.timeout_inherited = false;
                        cx.notify();
                    }
                });
            },
            cx.listener(|this, _, _, cx| {
                this.follow_redirects = !this.follow_redirects;
                this.follow_redirects_inherited = false;
                cx.notify();
            }),
            Some(SettingInheritance {
                inherited: self.timeout_inherited,
                on_click: Box::new(cx.listener(|this, _, window, cx| {
                    this.toggle_timeout_inheritance(window, cx);
                })),
            }),
            Some(SettingInheritance {
                inherited: self.follow_redirects_inherited,
                on_click: Box::new(cx.listener(|this, _, _, cx| {
                    this.toggle_redirect_inheritance(cx);
                })),
            }),
            cx,
        )
        .child(convert_json_control(
            convert_json,
            cx.listener(|this, _, _, cx| {
                this.convert_json_on_send = Some(!this.converts_json_on_send());
                cx.notify();
            }),
            Some(SettingInheritance {
                inherited: self.convert_json_on_send.is_none(),
                on_click: Box::new(cx.listener(|this, _, _, cx| {
                    this.convert_json_on_send = if this.convert_json_on_send.is_none() {
                        Some(this.converts_json_on_send())
                    } else {
                        None
                    };
                    cx.notify();
                })),
            }),
            cx,
        ))
        .max_w(rems(DETAIL_PANE_MAX_WIDTH_REMS))
        .mx_auto()
        .p_4()
    }

    fn json_body_content(
        &self,
        response: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        use BodyAction::*;
        let body = self.body(response);
        let loading = if response {
            self.response_loading
        } else {
            self.request_loading
        };
        let disabled = loading || body.converting;
        let palette = palette::get(cx);
        let owner = cx.weak_entity();
        let button = |action: BodyAction| {
            let owner = owner.clone();
            action
                .button(cx)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.run_body_action(response, action, window, cx)
                    });
                })
        };
        let key_owner = owner.clone();
        let revert_owner = owner.clone();
        let search = body.search.clone();
        div()
            .id(if response {
                "response-json-body"
            } else {
                "request-json-body"
            })
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let modifiers = event.keystroke.modifiers;
                let handled = match key {
                    "escape" => search.update(cx, |panel, cx| panel.dismiss(window, cx)),
                    "f3" => {
                        search.update(cx, |panel, cx| {
                            panel.navigate_match(modifiers.shift, cx)
                        });
                        true
                    }
                    "b" if !response
                        && (modifiers.control || modifiers.platform)
                        && !modifiers.alt
                        && !modifiers.shift =>
                    {
                        key_owner
                            .update(cx, |this, cx| {
                                this.run_body_action(false, Repair, window, cx);
                            })
                            .is_ok()
                    }
                    "i" if !response
                        && (modifiers.control || modifiers.platform)
                        && !modifiers.alt
                        && !modifiers.shift =>
                    {
                        key_owner
                            .update(cx, |this, cx| {
                                this.run_body_action(false, Indent, window, cx);
                            })
                            .is_ok()
                    }
                    _ => false,
                };
                if handled {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .child(
                Toolbar::new(if response {
                    "response-body-toolbar"
                } else {
                    "request-body-toolbar"
                })
                .h_auto()
                .min_h_8()
                .flex_wrap()
                .bg(palette.toolbar)
                .border_b_1()
                .border_color(palette.separator)
                .children(
                    BodyAction::EDITING
                        .into_iter()
                        .filter(|action| !response || !action.requires_editing())
                        .map(button),
                )
                .content(div().flex_1())
                .when(!response, |toolbar| {
                    toolbar
                        .content(button(Open))
                        .content(
                            Popover::new("confirm-revert-body")
                                .anchor(Anchor::TopRight)
                                .trigger(Revert.button(cx).disabled(disabled))
                                .content(move |_, _, cx| {
                                    let popover = cx.weak_entity();
                                    let owner = revert_owner.clone();
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child("Revert to the original request body?")
                                        .child(
                                            crate::bordered_action_button(
                                                "revert-request-body-confirm",
                                                "Revert",
                                                cx,
                                            )
                                            .on_click(
                                                move |_, window, cx| {
                                                    let _ = popover.update(cx, |state, cx| {
                                                        state.dismiss(window, cx)
                                                    });
                                                    let _ = owner.update(cx, |this, cx| {
                                                        this.run_body_action(
                                                            false, Revert, window, cx,
                                                        )
                                                    });
                                                    window.refresh();
                                                },
                                            ),
                                        )
                                }),
                        )
                        .content(button(Repair))
                        .content(button(Indent))
                        .content(button(Convert))
                })
                .content(button(Download)),
            )
            .child(body.search.clone())
            .when_some(body.error.clone(), |pane, error| {
                pane.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
            .when(body.converting || loading, |pane| {
                pane.child(div().px_2().py_1().text_xs().child(if body.converting {
                    "Converting to JSON…"
                } else {
                    "Loading body…"
                }))
            })
            .child({
                let busy_label = if !response {
                    editor_busy_label(body.editor.read(cx))
                } else {
                    None
                };
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(body.render(response, loading, cx))
                    .when_some(busy_label, |pane, label| {
                        pane.child(editor_busy_spinner(label, palette, cx))
                    })
            })
    }

    fn request_body_content(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(field) = self.body_textarea() {
            return Textarea::new(field)
                .appearance(false)
                .size_full()
                .font_family(cx.theme().mono_font_family.clone())
                .aria_label(if self.body_format == BodyFormat::Text {
                    "Text request body"
                } else {
                    "Request body fields, one name=value per line"
                })
                .into_any_element();
        }
        match self.body_format {
            BodyFormat::Json => self.json_body_content(false, cx).into_any_element(),
            BodyFormat::Binary => {
                let icon_color = cx.theme().muted_foreground;
                let highlight = palette::get(cx).selection;
                let drop_bounds = self.binary_drop_bounds.clone();
                let radius = cx.theme().radius;
                let content = div()
                    .id("binary-body")
                    .size_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(rems(3.0))
                    .pb_2()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1();
                let content = if let Some((name, size)) = self.binary_file.clone() {
                    let full_name = name.clone();
                    content
                        .child(
                            div()
                                .id("binary-file-name")
                                .max_w_full()
                                .truncate()
                                .text_sm()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(full_name.clone()).build(window, cx)
                                })
                                .child(name),
                        )
                        .child(div().text_xs().text_color(icon_color).child(size))
                        .child(
                            action_button("remove-binary-file", cx)
                                .with_size(Size::Small)
                                .tooltip("Remove file")
                                .accessibility_label("Remove file")
                                .icon(small_icon(
                                    include_bytes!("../../../assets/icons/delete.svg"),
                                    icon_color,
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_binary_file(window, cx)
                                })),
                        )
                } else {
                    let tab_id = self.tab_id;
                    let pick_binary = self.pick_binary.clone();
                    content.child(
                        action_button("request-binary-file", cx)
                            .size(rems(3.0))
                            .p_0()
                            .tooltip("Choose, drop, or paste file")
                            .accessibility_label("Choose file")
                            .child(
                                Icon::default()
                                    .data(include_bytes!("../../../assets/icons/open.svg"))
                                    .size(rems(2.0))
                                    .text_color(icon_color),
                            )
                            .on_click(move |_, _, _| {
                                let _ =
                                    pick_binary.call1(&JsValue::UNDEFINED, &JsValue::from(tab_id));
                            }),
                    )
                };
                div()
                    .id("binary-body-frame")
                    .relative()
                    .track_focus(&self.binary_focus)
                    .size_full()
                    .min_h_0()
                    .rounded(radius)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.binary_focus.focus(window, cx);
                        }),
                    )
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                drop_bounds.set(Some(bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when(self.binary_drag_over, |frame| {
                        frame.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(radius)
                                .border_1()
                                .border_dashed()
                                .border_color(highlight)
                                .bg(highlight.opacity(0.12)),
                        )
                    })
                    .child(content)
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    fn response_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.response_tab {
            0 => match self
                .response
                .as_ref()
                .filter(|response| !self.response_loading && response.bytes > 0)
                .map(|response| &response.format)
            {
                Some(ResponseFormat::Json) => self.json_body_content(true, cx).into_any_element(),
                Some(ResponseFormat::Text) => Textarea::new(&self.response_text)
                    .appearance(false)
                    .readonly(true)
                    .size_full()
                    .aria_label("Response text")
                    .into_any_element(),
                Some(ResponseFormat::Binary) => {
                    let download = self.download_response.clone();
                    let id = self.tab_id;
                    div()
                        .p_3()
                        .child(
                            Button::new("download-response")
                                .with_size(Size::Small)
                                .cursor_pointer()
                                .icon(
                                    Icon::default()
                                        .data(include_bytes!("../../../assets/icons/download.svg")),
                                )
                                .label("Download response")
                                .on_click(move |_, _, _| {
                                    let _ = download.call1(&JsValue::UNDEFINED, &JsValue::from(id));
                                }),
                        )
                        .into_any_element()
                }
                None => div().into_any_element(),
            },
            1 => self.response_headers.clone().into_any_element(),
            2 => detail("Cookies", "No response cookies").into_any_element(),
            _ => self.response_timeline(cx).into_any_element(),
        }
    }

    fn response_timeline(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mono = cx.theme().mono_font_family.clone();
        let label_font = cx.theme().font_family.clone();
        let (request_foreground, response_foreground) = timeline_foregrounds();
        let summary_foreground = cx.theme().foreground.opacity(0.5);
        let separator = cx.theme().border.opacity(0.5);
        div()
            .id("response-timeline-pane")
            .key_context(TIMELINE_CONTEXT)
            .track_focus(&self.timeline.focus)
            .on_action(cx.listener(|this, _: &Copy, window, cx| {
                let text = this.timeline.selected_text(window, cx);
                if text.is_empty() {
                    cx.propagate();
                    return;
                }
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }))
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .text_sm()
            .child(
                timeline_row(
                    div().child(TimelineRowHandles::cell(
                        "timeline-header-event",
                        &self.timeline.header.label,
                        0,
                        cx,
                    )),
                    TimelineRowHandles::cell(
                        "timeline-header-time",
                        &self.timeline.header.time,
                        1,
                        cx,
                    ),
                    TimelineRowHandles::cell(
                        "timeline-header-cumulative",
                        &self.timeline.header.cumulative,
                        2,
                        cx,
                    ),
                )
                .py_1()
                .text_xs()
                .border_b_1()
                .border_color(separator)
                .text_color(summary_foreground),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("response-timeline")
                            .flex_1()
                            .min_h_0()
                            .track_scroll(&self.timeline.scroll)
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(self.timeline.rows.iter().enumerate().map(|(index, row)| {
                                let order = (index as u64 + 1) * 3;
                                let foreground = match row.side {
                                    TimelineSide::Request => request_foreground,
                                    TimelineSide::Response => response_foreground,
                                };
                                timeline_row(
                                    div().font_family(label_font.clone()).italic().child(
                                        TimelineRowHandles::cell(
                                            ("timeline-event-label", index),
                                            &row.handles.label,
                                            order,
                                            cx,
                                        ),
                                    ),
                                    TimelineRowHandles::cell(
                                        ("timeline-event-time", index),
                                        &row.handles.time,
                                        order + 1,
                                        cx,
                                    ),
                                    TimelineRowHandles::cell(
                                        ("timeline-event-cumulative", index),
                                        &row.handles.cumulative,
                                        order + 2,
                                        cx,
                                    ),
                                )
                                .text_color(foreground)
                                .font_family(mono.clone())
                            }))
                            .when_some(self.timeline.total.as_ref(), |list, total| {
                                let order = (self.timeline.rows.len() as u64 + 1) * 3;
                                list.child(
                                    timeline_row(
                                        div().font_family(label_font.clone()).text_xs().child(
                                            TimelineRowHandles::cell(
                                                "timeline-total-label",
                                                &total.label,
                                                order,
                                                cx,
                                            ),
                                        ),
                                        TimelineRowHandles::cell(
                                            "timeline-total-time",
                                            &total.time,
                                            order + 1,
                                            cx,
                                        ),
                                        TimelineRowHandles::cell(
                                            "timeline-total-cumulative",
                                            &total.cumulative,
                                            order + 2,
                                            cx,
                                        ),
                                    )
                                    .mt_1()
                                    .py_1()
                                    .font_family(mono.clone())
                                    .border_t_1()
                                    .border_color(separator)
                                    .text_color(summary_foreground),
                                )
                            }),
                    )
                    .vertical_scrollbar(&self.timeline.scroll),
            )
    }

    fn editor_panel(&self, response: bool, cx: &mut Context<Self>) -> Div {
        let content = if response {
            self.response_content(cx)
        } else {
            self.request_content(cx)
        };
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .pb_2()
            .child(self.tabs(response, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .px_2()
                    .child(content),
            )
    }

    fn resize_panes(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let fraction = fraction.clamp(MIN_PANE_FRACTION, 1.0 - MIN_PANE_FRACTION);
        if self.request_fraction != fraction {
            self.request_fraction = fraction;
            cx.notify();
        }
    }
}

impl Render for HttpClient {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette::get(cx);
        let tab_background = self.tab_color.background();
        let request_background = palette.background;
        let response_background = palette.toolbar;
        let divider_highlight = palette.selection;
        let radius = cx.theme().radius;
        let axis = self.pane_layout.read(cx).axis(window.viewport_size().width);
        let stacked = axis == Axis::Vertical;
        let spacing = rems(PANE_SPACING_REMS);
        div()
            .id(("request-workspace", self.tab_id as usize))
            .size_full()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .when(stacked, |panes| panes.flex_col())
            .overflow_hidden()
            .p(spacing)
            .bg(tab_background)
            .role(Role::TabPanel)
            .aria_label("Request")
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<PaneResize>, window, cx| {
                    if event.drag(cx).0 != axis {
                        return;
                    }
                    let inset = spacing.to_pixels(window.rem_size());
                    let extent = event.bounds.size.along(axis) - inset * 2.0;
                    if extent > px(0.0) {
                        let pointer = event.event.position.along(axis);
                        let divider_center = event.bounds.origin.along(axis) + inset * 1.5;
                        this.resize_panes((pointer - divider_center) / extent, cx);
                    }
                },
            ))
            .child(
                div()
                    .id("request-pane")
                    .focusable()
                    .key_context(REQUEST_PANE_CONTEXT)
                    .capture_action(cx.listener(|this, _: &SendRequest, window, cx| {
                        cx.stop_propagation();
                        this.send_request(window, cx);
                    }))
                    .when(stacked, |pane| {
                        pane.w_full().h(relative(self.request_fraction))
                    })
                    .when(!stacked, |pane| {
                        pane.w(relative(self.request_fraction)).h_full()
                    })
                    .min_w_0()
                    .min_h_0()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(self.request_bar(cx))
                    .child(
                        self.editor_panel(false, cx)
                            .rounded(radius)
                            .bg(request_background),
                    ),
            )
            .child(
                div()
                    .id("request-response-divider")
                    .role(Role::Splitter)
                    .aria_label("Resize request and response panes")
                    .aria_orientation(if stacked {
                        gpui_kit::accesskit::Orientation::Horizontal
                    } else {
                        gpui_kit::accesskit::Orientation::Vertical
                    })
                    .tab_index(0)
                    .flex_none()
                    .when(stacked, |divider| {
                        divider
                            .w_full()
                            .h(spacing)
                            .cursor(CursorStyle::ResizeUpDown)
                    })
                    .when(!stacked, |divider| {
                        divider
                            .w(spacing)
                            .h_full()
                            .cursor(CursorStyle::ResizeLeftRight)
                    })
                    .hover(move |style| style.bg(divider_highlight))
                    .focus_visible(move |style| style.bg(divider_highlight))
                    .on_drag(PaneResize(axis), |_, _, _, cx| cx.new(|_| EmptyView))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let Some(delta) = pane_resize_delta(axis, &event.keystroke.key) else {
                            return;
                        };
                        window.prevent_default();
                        cx.stop_propagation();
                        this.resize_panes(this.request_fraction + delta, cx);
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when(stacked, |pane| pane.w_full())
                    .when(!stacked, |pane| pane.h_full())
                    .flex()
                    .flex_col()
                    .rounded(radius)
                    .overflow_hidden()
                    .bg(response_background)
                    .child(self.response_status(cx))
                    .child(self.editor_panel(true, cx)),
            )
    }
}

#[cfg(test)]
mod pane_split_tests {
    use super::*;

    #[test]
    fn stacks_only_below_700_pixels() {
        assert_eq!(PaneLayout::Automatic.axis(px(699.)), Axis::Vertical);
        assert_eq!(PaneLayout::Automatic.axis(px(700.)), Axis::Horizontal);
    }

    #[test]
    fn manual_layout_overrides_the_breakpoint() {
        assert_eq!(PaneLayout::SideBySide.axis(px(699.)), Axis::Horizontal);
        assert_eq!(PaneLayout::Stacked.axis(px(700.)), Axis::Vertical);
    }

    #[test]
    fn splitter_arrows_follow_the_resize_axis() {
        assert!(
            pane_resize_delta(Axis::Vertical, "up")
                .unwrap()
                .is_sign_negative()
        );
        assert!(
            pane_resize_delta(Axis::Vertical, "down")
                .unwrap()
                .is_sign_positive()
        );
        assert_eq!(pane_resize_delta(Axis::Vertical, "left"), None);
        assert!(
            pane_resize_delta(Axis::Horizontal, "left")
                .unwrap()
                .is_sign_negative()
        );
        assert!(
            pane_resize_delta(Axis::Horizontal, "right")
                .unwrap()
                .is_sign_positive()
        );
        assert_eq!(pane_resize_delta(Axis::Horizontal, "down"), None);
    }
}

struct WorkspaceTab {
    id: u32,
    name: Option<SharedString>,
    archive_id: Option<SharedString>,
    client: Entity<HttpClient>,
    archiving: bool,
    displayed_left: Cell<Pixels>,
    _url_subscription: Subscription,
}

impl WorkspaceTab {
    fn display_name(&self) -> SharedString {
        self.name
            .clone()
            .unwrap_or_else(|| default_tab_name(self.id))
    }

    fn snapshot(&self, cx: &App) -> SavedTab {
        let client = self.client.read(cx);
        SavedTab {
            id: self.id,
            name: self.name.clone(),
            color: client.tab_color.index(),
            archive_id: self.archive_id.clone(),
            request: client.save_request(cx),
            json_body: (!client.request_loading)
                .then(|| client.request.editor.read(cx).text().to_string()),
        }
    }

    fn notify_closed(&self, callback: &Function, remember: bool, cx: &App) {
        let snapshot = if remember {
            let json = serde_json::to_string(&self.snapshot(cx)).expect("Serialize closed request");
            JsValue::from_str(&json)
        } else {
            JsValue::UNDEFINED
        };
        let _ = callback.call2(&JsValue::UNDEFINED, &JsValue::from(self.id), &snapshot);
    }
}

struct WorkspaceTabDrag {
    id: u32,
    start: Point<Pixels>,
    moved: bool,
    start_left: Pixels,
    left: Pixels,
}

const WORKSPACE_TAB_SLIDE: Duration = Duration::from_millis(150);

pub(super) struct Workspace {
    tabs: Vec<WorkspaceTab>,
    next_tab_id: u32,
    next_tab_color: TabColor,
    active_tab: u32,
    tab_drag: Option<WorkspaceTabDrag>,
    raised_tab: Option<u32>,
    callbacks: ClientCallbacks,
    pane_layout: Entity<PaneLayout>,
    defaults: RequestDefaults,
    persist_request_defaults: Function,
    settings_dialog: Option<Entity<RequestDefaultsDialog>>,
    settings_previous_focus: Option<FocusHandle>,
    saved_requests: Option<Entity<SavedRequestsPane>>,
    archive_icon: Arc<gpui_kit::Image>,
    saved_request_restore_in_progress: bool,
    saved_request_restore_tab: Option<u32>,
    saved_requests_previous_focus: Option<FocusHandle>,
    tab_rename: Option<Entity<RenameTab>>,
    rename_previous_focus: Option<FocusHandle>,
    colors_icon: Arc<gpui_kit::Image>,
}

impl Workspace {
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        callbacks: ClientCallbacks,
        preview: Preview,
        defaults: RequestDefaults,
        persist_request_defaults: Function,
    ) -> Self {
        let pane_layout = cx.new(|_| PaneLayout::Automatic);
        let first_tab = cx.new(|cx| {
            HttpClient::new(
                window,
                cx,
                0,
                &callbacks,
                RequestSource::Preview(preview),
                &defaults,
                pane_layout.clone(),
                TabColor::sequence(0),
            )
        });
        Self {
            tabs: vec![WorkspaceTab {
                id: 0,
                name: None,
                archive_id: None,
                _url_subscription: Self::subscribe_to_url(&first_tab, cx),
                client: first_tab,
                archiving: false,
                displayed_left: Cell::new(px(0.)),
            }],
            next_tab_id: 1,
            next_tab_color: TabColor::sequence(1),
            active_tab: 0,
            tab_drag: None,
            raised_tab: None,
            callbacks,
            pane_layout,
            defaults,
            persist_request_defaults,
            settings_dialog: None,
            settings_previous_focus: None,
            saved_requests: None,
            archive_icon: Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Svg,
                include_bytes!("../../../assets/icons/archive.svg").to_vec(),
            )),
            saved_request_restore_in_progress: false,
            saved_request_restore_tab: None,
            saved_requests_previous_focus: None,
            tab_rename: None,
            rename_previous_focus: None,
            colors_icon: Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Svg,
                include_bytes!("../../../assets/icons/colors.svg").to_vec(),
            )),
        }
    }

    fn pane_layout_button(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let mode = *self.pane_layout.read(cx);
        let layout = self.pane_layout.clone();
        let icon = match mode.axis(window.viewport_size().width) {
            Axis::Horizontal => {
                include_bytes!("../../../assets/icons/split-vertically.svg").as_slice()
            }
            Axis::Vertical => {
                include_bytes!("../../../assets/icons/split-horizontally.svg").as_slice()
            }
        };
        action_button("http-client-pane-layout", cx)
            .with_size(Size::Small)
            .icon(Icon::default().data(icon))
            .tooltip("Pane layout")
            .accessibility_label("Pane layout")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                PaneLayout::OPTIONS
                    .into_iter()
                    .fold(menu.with_size(Size::Small), |menu, option| {
                        let layout = layout.clone();
                        menu.item(checked_menu_item(option.label(), mode == option).on_click(
                            move |_, _, cx| {
                                layout.update(cx, |mode, cx| {
                                    if *mode != option {
                                        *mode = option;
                                        cx.notify();
                                    }
                                });
                            },
                        ))
                    })
            })
    }

    fn set_tab_color(tab: &WorkspaceTab, color: TabColor, cx: &mut Context<Self>) {
        tab.client.update(cx, |client, cx| {
            if client.tab_color != color {
                client.tab_color = color;
                cx.notify();
            }
        });
    }

    fn reset_tab_colors(&mut self, cx: &mut Context<Self>) {
        for (slot, tab) in self.tabs.iter().enumerate() {
            Self::set_tab_color(tab, TabColor::sequence(slot), cx);
        }
        self.next_tab_color = TabColor::sequence(self.tabs.len());
        cx.notify();
    }

    fn open_tab_rename(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_dialog.is_some()
            || self.saved_requests.is_some()
            || self.tab_rename.is_some()
        {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let name = tab.display_name();
        let owner = cx.weak_entity();
        self.rename_previous_focus = window.focused(cx);
        self.tab_rename = Some(cx.new(|cx| RenameTab::new(owner, id, name, window, cx)));
        cx.notify();
    }

    pub(super) fn finish_tab_rename(
        &mut self,
        id: u32,
        name: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(name) = name
            && let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id)
        {
            tab.name = (!name.is_empty() && name != default_tab_name(id)).then_some(name);
        }
        self.tab_rename = None;
        if let Some(focus) = self.rename_previous_focus.take() {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    fn tab_menu(
        owner: &WeakEntity<Self>,
        id: u32,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(workspace) = owner.upgrade() else {
            return menu;
        };
        let tabs = &workspace.read(cx).tabs;
        let Some(tab) = tabs.iter().find(|tab| tab.id == id) else {
            return menu;
        };
        let archiving = tab.archiving;
        let client = tab.client.read(cx);
        let archive_disabled = archiving || client.send_disabled();
        let duplicate_disabled = client.request_loading;
        let current_color = client.tab_color;
        let any_archiving = tabs.iter().any(|tab| tab.archiving);
        let others_archiving = tabs.iter().any(|tab| tab.id != id && tab.archiving);
        let has_other_tabs = tabs.len() > 1;
        let (close_all, close_others) = (owner.clone(), owner.clone());
        let duplicate = owner.clone();
        let (rename, colors, archive, close) =
            (owner.clone(), owner.clone(), owner.clone(), owner.clone());
        menu.with_size(Size::Small)
            .item(PopupMenuItem::new("Rename").disabled(archiving).on_click(
                move |_, window, cx| {
                    let owner = rename.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = owner.update(cx, |workspace, cx| {
                            workspace.open_tab_rename(id, window, cx)
                        });
                    });
                },
            ))
            .submenu("Change color", window, cx, move |menu, _, _| {
                TabColor::all().fold(menu.with_size(Size::Small), |menu, color| {
                    let owner = colors.clone();
                    let option = PopupMenuItem::element(move |_, _| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size_3().rounded_sm().bg(color.background()))
                            .child(color.name())
                    })
                    .checked(color == current_color);
                    let option = if color == current_color {
                        option.icon(
                            Icon::default().data(include_bytes!("../../../assets/icons/check.svg")),
                        )
                    } else {
                        option
                    };
                    menu.item(option.on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |workspace, cx| {
                            if let Some(tab) = workspace.tabs.iter().find(|tab| tab.id == id) {
                                Self::set_tab_color(tab, color, cx);
                                cx.notify();
                            }
                        });
                    }))
                })
            })
            .item(
                PopupMenuItem::new("Duplicate")
                    .disabled(duplicate_disabled)
                    .on_click(move |_, window, cx| {
                        let _ = duplicate.update(cx, |workspace, cx| {
                            workspace.duplicate_tab(id, window, cx);
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("Archive")
                    .disabled(archive_disabled)
                    .on_click(move |_, _, cx| {
                        let _ = archive.update(cx, |workspace, cx| workspace.archive_tab(id, cx));
                    }),
            )
            .item(
                PopupMenuItem::new("Close")
                    .disabled(archiving)
                    .on_click(move |_, window, cx| {
                        let _ =
                            close.update(cx, |workspace, cx| workspace.close_tab(id, window, cx));
                    }),
            )
            .item(
                PopupMenuItem::new("Close all")
                    .disabled(any_archiving)
                    .on_click(move |_, window, cx| {
                        let _ = close_all.update(cx, |workspace, cx| {
                            workspace.close_tabs_except(None, window, cx)
                        });
                    }),
            )
            .item(
                PopupMenuItem::new("Close other tabs")
                    .disabled(!has_other_tabs || others_archiving)
                    .on_click(move |_, window, cx| {
                        let _ = close_others.update(cx, |workspace, cx| {
                            workspace.close_tabs_except(Some(id), window, cx)
                        });
                    }),
            )
    }

    pub(super) fn save_defaults(
        &mut self,
        defaults: RequestDefaults,
        persist_to_storage: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.defaults = defaults;
        self.apply_defaults_to_tabs(window, cx);
        if !persist_to_storage {
            return true;
        }
        serde_json::to_string(&self.defaults).is_ok_and(|value| {
            self.persist_request_defaults
                .call1(&JsValue::UNDEFINED, &JsValue::from_str(&value))
                .is_ok()
        })
    }

    fn apply_defaults_to_tabs(&self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.client.update(cx, |client, cx| {
                client.apply_defaults(&self.defaults, window, cx)
            });
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saved_requests.is_some() || self.tab_rename.is_some() {
            return;
        }
        if let Some(dialog) = &self.settings_dialog {
            let focus = dialog.read(cx).focus_handle(cx);
            window.on_next_frame(move |window, cx| focus.focus(window, cx));
            return;
        }
        let owner = cx.weak_entity();
        let dialog = cx.new(|cx| RequestDefaultsDialog::new(&self.defaults, owner, window, cx));
        self.settings_previous_focus = window.focused(cx);
        let focus = dialog.read(cx).focus_handle(cx);
        self.settings_dialog = Some(dialog);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_dialog = None;
        if self.defaults.clear_live_header_ids() {
            self.apply_defaults_to_tabs(window, cx);
        }
        if let Some(previous) = self.settings_previous_focus.take() {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    fn saved_entries(&self, list: RequestList, cx: &App) -> Result<Vec<SavedRequestEntry>, String> {
        let json = self
            .callbacks
            .list_saved_requests
            .call1(&JsValue::UNDEFINED, &JsValue::from_str(list.key()))
            .map_err(|error| format!("Could not read saved requests: {error:?}"))?
            .as_string()
            .ok_or_else(|| "Could not read saved requests.".to_owned())?;
        let mut stored: Vec<SavedRequestEntry> = serde_json::from_str(&json)
            .map_err(|error| format!("Could not read saved requests: {error}"))?;
        match list {
            RequestList::Archive => {
                let mut open_tabs: std::collections::HashMap<_, _> = self
                    .tabs
                    .iter()
                    .rev()
                    .filter_map(|tab| {
                        let id = tab.archive_id.as_ref()?;
                        Some((
                            id.as_str(),
                            (tab.id, tab.client.read(cx).tab_color.background()),
                        ))
                    })
                    .collect();
                if let Some(tab) = self
                    .tab_index(self.active_tab)
                    .map(|index| &self.tabs[index])
                    && let Some(id) = &tab.archive_id
                {
                    open_tabs.insert(
                        id.as_str(),
                        (tab.id, tab.client.read(cx).tab_color.background()),
                    );
                }
                for entry in &mut stored {
                    entry.set_open_tab(|id| open_tabs.get(id).copied());
                }
                Ok(stored)
            }
            RequestList::Search => Ok(Vec::new()),
            RequestList::History => {
                let mut entries = Vec::with_capacity(self.tabs.len() + stored.len());
                entries.extend(
                    self.tabs
                        .iter()
                        .filter(|tab| Some(tab.id) != self.saved_request_restore_tab)
                        .map(|tab| {
                            let client = tab.client.read(cx);
                            SavedRequestEntry::open(
                                tab.id,
                                client.method.label(),
                                client.url.read(cx).value().to_string(),
                                client.tab_color.background(),
                                client.dates,
                            )
                        }),
                );
                entries.extend(stored);
                Ok(entries)
            }
        }
    }

    pub(super) fn start_request_search(
        &self,
        id: u32,
        query: &str,
        include_open_tabs: bool,
        cx: &App,
    ) -> Result<(), String> {
        let active_tabs: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| include_open_tabs && Some(tab.id) != self.saved_request_restore_tab)
            .map(|tab| tab.snapshot(cx))
            .collect();
        let snapshots = serde_json::to_string(&active_tabs).map_err(|error| error.to_string())?;
        self.callbacks
            .list_saved_requests
            .call4(
                &JsValue::UNDEFINED,
                &JsValue::from_str(RequestList::Search.key()),
                &JsValue::from_str(query),
                &JsValue::from_str(&snapshots),
                &JsValue::from(id),
            )
            .map(|_| ())
            .map_err(|error| {
                js_sys::Reflect::get(&error, &JsValue::from_str("message"))
                    .ok()
                    .and_then(|value| value.as_string())
                    .unwrap_or_else(|| "Could not search requests.".into())
            })
    }

    pub(super) fn finish_request_search(
        &self,
        id: u32,
        json: &str,
        error: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = &self.saved_requests else {
            return;
        };
        if !pane.read(cx).is_waiting_for_search(id) {
            return;
        }
        let result = if error.is_empty() {
            self.search_results(json, cx)
        } else {
            Err(error)
        };
        pane.update(cx, |pane, cx| pane.finish_search(result, cx));
    }

    fn search_results(&self, json: &str, cx: &App) -> Result<Vec<SavedRequestEntry>, String> {
        let mut entries: Vec<SavedRequestEntry> =
            serde_json::from_str(json).map_err(|error| error.to_string())?;
        for entry in &mut entries {
            let (list, id) = entry.source();
            let tab = match list {
                RequestList::Archive => self
                    .tabs
                    .iter()
                    .filter(|tab| tab.archive_id.as_deref() == Some(id))
                    .max_by_key(|tab| tab.id == self.active_tab),
                RequestList::History => self
                    .open_history_tab(list, id)
                    .and_then(|id| self.tab_index(id))
                    .map(|index| &self.tabs[index]),
                RequestList::Search => None,
            };
            let target = tab.map(|tab| (tab.id, tab.client.read(cx).tab_color.background()));
            entry.set_open_tab(|_| target);
        }
        Ok(entries)
    }

    fn open_saved_requests(
        &mut self,
        list: RequestList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_dialog.is_some()
            || self.saved_requests.is_some()
            || self.tab_rename.is_some()
        {
            return;
        }
        let owner = cx.weak_entity();
        let entries = if list == RequestList::Search {
            Ok(Vec::new())
        } else {
            self.saved_entries(list, cx)
        };
        let archive = cx.new(|cx| {
            SavedRequestsPane::new(
                owner,
                list,
                entries,
                self.saved_request_restore_in_progress,
                window,
                cx,
            )
        });
        self.saved_requests_previous_focus = window.focused(cx);
        let focus = archive.read(cx).focus_handle(cx);
        self.saved_requests = Some(archive);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_saved_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .callbacks
            .list_saved_requests
            .call1(&JsValue::UNDEFINED, &JsValue::from_str("cancel_search"));
        self.saved_requests = None;
        if let Some(previous) = self.saved_requests_previous_focus.take() {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn restore_saved_request(
        &mut self,
        list: RequestList,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        if self.saved_request_restore_in_progress {
            return Err("A request is already being restored.".into());
        }
        if let Some(id) = self.open_history_tab(list, id) {
            self.focus_saved_request_tab(id, window, cx);
            return Ok(false);
        }
        self.callbacks
            .restore_saved_request
            .call2(
                &JsValue::UNDEFINED,
                &JsValue::from_str(list.key()),
                &JsValue::from_str(id),
            )
            .map_err(|error| format!("Could not restore the request: {error:?}"))?;
        self.saved_request_restore_in_progress = true;
        Ok(true)
    }

    pub(super) fn focus_saved_request_tab(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tab_index(id).is_some() {
            self.close_saved_requests(window, cx);
            self.activate_request_tab(id, window, cx);
        }
    }

    fn open_history_tab(&self, list: RequestList, id: &str) -> Option<u32> {
        if list != RequestList::History {
            return None;
        }
        id.parse().ok().filter(|id| self.tab_index(*id).is_some())
    }

    pub(super) fn delete_saved_request(&self, list: RequestList, id: &str) -> Result<(), String> {
        if self.open_history_tab(list, id).is_some() {
            return Err("Close the tab before deleting it from history.".into());
        }
        self.callbacks
            .delete_saved_request
            .call2(
                &JsValue::UNDEFINED,
                &JsValue::from_str(list.key()),
                &JsValue::from_str(id),
            )
            .map(|_| ())
            .map_err(|error| format!("Could not delete the saved request: {error:?}"))
    }

    pub(super) fn preview_saved_request(
        &self,
        list: RequestList,
        id: &str,
        cx: &App,
    ) -> Result<SavedRequestPreview, String> {
        let snapshot = self
            .open_history_tab(list, id)
            .and_then(|id| self.tab_index(id))
            .map_or(JsValue::UNDEFINED, |index| {
                let json = serde_json::to_string(&self.tabs[index].snapshot(cx))
                    .expect("Serialize request preview");
                JsValue::from_str(&json)
            });
        let json = self
            .callbacks
            .preview_saved_request
            .call3(
                &JsValue::UNDEFINED,
                &JsValue::from_str(list.key()),
                &JsValue::from_str(id),
                &snapshot,
            )
            .map_err(|error| format!("Could not read the saved request: {error:?}"))?
            .as_string()
            .ok_or_else(|| "Could not read the saved request.".to_owned())?;
        serde_json::from_str(&json)
            .map_err(|error| format!("Could not read the saved request: {error}"))
    }

    pub(super) fn open_archived_request(
        &mut self,
        archive_id: String,
        archived: ArchivedRequest,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<u32, String> {
        if !self.saved_request_restore_in_progress || self.saved_request_restore_tab.is_some() {
            return Err("No request is waiting to be restored.".into());
        }
        if archived.request.timeout_ms > 999_000 || archived.request.timeout_ms % 1000 != 0 {
            return Err("The archived request has an invalid timeout.".into());
        }
        let id = self.insert_tab(
            RequestSource::Archive {
                request: archived.request,
                text,
                dates: archived.dates,
            },
            archived.name,
            window,
            cx,
        );
        self.tabs[0].archive_id = Some(archive_id.into());
        self.saved_request_restore_tab = Some(id);
        cx.notify();
        Ok(id)
    }

    pub(super) fn open_history_request(
        &mut self,
        saved: SavedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<u32, String> {
        if !self.saved_request_restore_in_progress
            || self.saved_request_restore_tab.is_some()
            || saved.id >= u32::MAX - 1
            || self.tab_index(saved.id).is_some()
        {
            return Err("The history entry cannot be reopened.".into());
        }
        let id = saved.id;
        let tab = self.restore_saved_tab(saved, window, cx);
        self.tabs.insert(0, tab);
        self.next_tab_id = self.next_tab_id.max(id + 1);
        self.saved_request_restore_tab = Some(id);
        cx.notify();
        Ok(id)
    }

    pub(super) fn finish_saved_request_restore(
        &mut self,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.saved_request_restore_in_progress = false;
        let tab_id = self.saved_request_restore_tab.take();
        if error.is_empty() {
            self.close_saved_requests(window, cx);
            if let Some(id) = tab_id.filter(|id| self.tab(*id).is_some()) {
                self.activate_request_tab(id, window, cx);
            }
        } else {
            if let Some(id) = tab_id {
                self.remove_tab(id, false, window, cx);
            }
            if let Some(archive) = &self.saved_requests {
                archive.update(cx, |archive, cx| {
                    archive.set_restore_status(false, Some(error), cx)
                });
            }
        }
    }

    pub(super) fn tab(&self, id: u32) -> Option<Entity<HttpClient>> {
        self.tabs
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| tab.client.clone())
    }

    pub(super) fn selected_response_text(&self, window: &mut Window, cx: &mut App) -> String {
        if self.settings_dialog.is_some()
            || self.saved_requests.is_some()
            || self.tab_rename.is_some()
        {
            return String::new();
        }
        let client = self.tab(self.active_tab).expect("Active request tab");
        let (response_tab, headers) = {
            let tab = client.read(cx);
            (tab.response_tab, tab.response_headers.clone())
        };
        match response_tab {
            1 => headers.update(cx, |headers, cx| headers.selected_text(window, cx)),
            3 => client.update(cx, |tab, cx| tab.timeline.selected_text(window, cx)),
            _ => String::new(),
        }
    }

    pub(super) fn binary_drop_tab(&self, position: Point<Pixels>, cx: &App) -> Option<u32> {
        if self.settings_dialog.is_some()
            || self.saved_requests.is_some()
            || self.tab_rename.is_some()
        {
            return None;
        }
        let client = self.tab(self.active_tab)?;
        client
            .read(cx)
            .accepts_binary_drop(position, cx)
            .then_some(self.active_tab)
    }

    pub(super) fn binary_paste_tab(&self, window: &Window, cx: &App) -> Option<u32> {
        if self.settings_dialog.is_some()
            || self.saved_requests.is_some()
            || self.tab_rename.is_some()
        {
            return None;
        }
        let client = self.tab(self.active_tab)?;
        client
            .read(cx)
            .accepts_binary_paste(window, cx)
            .then_some(self.active_tab)
    }

    pub(super) fn set_binary_drag_over(&mut self, target: Option<u32>, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            let tab_active = target == Some(tab.id);
            tab.client
                .update(cx, |client, cx| client.set_binary_drag_over(tab_active, cx));
        }
    }

    fn subscribe_to_url(tab: &Entity<HttpClient>, cx: &mut Context<Self>) -> Subscription {
        let url = tab.read(cx).url.clone();
        cx.subscribe(&url, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
    }

    fn select_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.tab_index(id).is_none() {
            return;
        }
        self.active_tab = id;
        cx.notify();
    }

    fn tab_index(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn tab_slots(&self, window: &Window) -> Vec<TabSlot> {
        visible_tab_slots(
            window.viewport_size().width,
            window.rem_size(),
            self.tabs.len(),
            self.tab_index(self.active_tab).unwrap_or(0),
        )
    }

    fn start_tab_drag(&mut self, id: u32, position: Point<Pixels>) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let left = tab.displayed_left.get();
        self.tab_drag = Some(WorkspaceTabDrag {
            id,
            start: position,
            moved: false,
            start_left: left,
            left,
        });
    }

    fn drag_tab_to(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = &self.tab_drag else {
            return false;
        };
        let delta = position.x - drag.start.x;
        if !drag.moved && f32::from(delta).abs() <= 4.0 {
            return false;
        }
        let source = drag.id;
        let source_left = drag.start_left;
        let slots = self.tab_slots(window);
        let Some(source_index) = self.tab_index(source) else {
            return false;
        };
        let Some(slot_index) = slots.iter().position(|slot| slot.index == source_index) else {
            return false;
        };
        let slot = &slots[slot_index];
        let end = slots
            .last()
            .map_or(slot.width, |last| last.left + last.width);
        let left = (source_left + delta).clamp(px(0.0), end - slot.width);
        let right = left + slot.width;
        let target = if left < slot.left {
            slots[..slot_index]
                .iter()
                .find(|other| left < other.left + other.width / 2.0)
        } else {
            slots[slot_index + 1..]
                .iter()
                .rev()
                .find(|other| other.index < slots.len() && right > other.left + other.width / 2.0)
        };
        let drag = self.tab_drag.as_mut().expect("Active tab drag");
        drag.moved = true;
        drag.left = left;
        self.raised_tab = Some(source);
        if let Some(target) = target {
            let tab = self.tabs.remove(source_index);
            self.tabs.insert(target.index, tab);
        }
        cx.notify();
        true
    }

    fn finish_tab_drag(&mut self, cx: &mut Context<Self>) {
        if self.tab_drag.take().is_some_and(|drag| drag.moved) {
            cx.notify();
        }
    }

    fn tab_drag_events(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moving = owner.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moving.update(cx, |this, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                this.drag_tab_to(event.position, window, cx);
                            } else {
                                this.finish_tab_drag(cx);
                            }
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let dragged = owner
                            .update(cx, |this, cx| {
                                let dragged = this.drag_tab_to(event.position, window, cx);
                                this.finish_tab_drag(cx);
                                dragged
                            })
                            .unwrap_or(false);
                        if dragged {
                            cx.stop_propagation();
                        }
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn insert_tab(
        &mut self,
        source: RequestSource,
        name: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u32 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let color = self.next_tab_color;
        self.next_tab_color = color.next();
        let tab = self.create_tab(id, name, color, source, window, cx);
        self.tabs.insert(0, tab);
        id
    }

    fn create_tab(
        &self,
        id: u32,
        name: Option<SharedString>,
        color: TabColor,
        source: RequestSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WorkspaceTab {
        let tab = cx.new(|cx| {
            HttpClient::new(
                window,
                cx,
                id,
                &self.callbacks,
                source,
                &self.defaults,
                self.pane_layout.clone(),
                color,
            )
        });
        WorkspaceTab {
            id,
            name,
            archive_id: None,
            _url_subscription: Self::subscribe_to_url(&tab, cx),
            client: tab,
            archiving: false,
            displayed_left: Cell::new(px(0.)),
        }
    }

    fn restore_saved_tab(
        &self,
        saved: SavedTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WorkspaceTab {
        let mut tab = self.create_tab(
            saved.id,
            saved.name,
            TabColor::sequence(saved.color),
            RequestSource::Session(saved.request),
            window,
            cx,
        );
        tab.archive_id = saved.archive_id;
        tab
    }

    pub(super) fn save_open_tabs(&self, cx: &App) -> OpenTabs {
        OpenTabs {
            active_tab: self.active_tab,
            next_tab_color: Some(self.next_tab_color.index()),
            next_tab_id: Some(self.next_tab_id),
            tabs: self
                .tabs
                .iter()
                .filter(|tab| {
                    Some(tab.id) != self.saved_request_restore_tab || tab.id == self.active_tab
                })
                .map(|tab| tab.snapshot(cx))
                .collect(),
        }
    }

    pub(super) fn restore_open_tabs(
        &mut self,
        saved: OpenTabs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(next_id) = next_open_tab_id(saved.active_tab, saved.tabs.iter().map(|tab| tab.id))
        else {
            return false;
        };
        self.next_tab_id = saved
            .next_tab_id
            .filter(|id| *id < u32::MAX - 1)
            .map_or(next_id, |id| id.max(next_id));
        self.next_tab_color = saved.next_tab_color();
        self.tabs = saved
            .tabs
            .into_iter()
            .map(|tab| self.restore_saved_tab(tab, window, cx))
            .collect();
        self.select_tab(saved.active_tab, cx);
        true
    }

    fn activate_request_tab(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.select_tab(id, cx);
        if self.saved_requests.is_none()
            && self.settings_dialog.is_none()
            && self.tab_rename.is_none()
            && let Some(tab) = self.tab(id)
        {
            tab.read(cx).url.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    fn add_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.insert_tab(RequestSource::Preview(Preview::default()), None, window, cx);
        self.activate_request_tab(id, window, cx);
        if let Err(error) = self.callbacks.load_request.call2(
            &JsValue::UNDEFINED,
            &JsValue::from(id),
            &JsValue::from_str(""),
        ) {
            self.tab(id)
                .expect("New request tab")
                .update(cx, |tab, cx| {
                    tab.set_request_loading(false, cx);
                    tab.finish_request_error(
                        format!("Could not initialize request: {error:?}"),
                        Vec::new(),
                        window,
                        cx,
                    );
                });
        }
    }

    fn duplicate_tab(&mut self, source: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == source) else {
            return;
        };
        let client = tab.client.read(cx);
        if client.request_loading {
            return;
        }
        let name = duplicate_tab_name(
            &tab.display_name(),
            self.tabs.iter().map(WorkspaceTab::display_name),
        );
        let mut request = client.save_request(cx);
        request.dates = RequestDates::new_request();
        let body = client.request.editor.read(cx).text().to_string();
        let id = self.insert_tab(RequestSource::Session(request), Some(name), window, cx);
        self.activate_request_tab(id, window, cx);
        if let Err(error) = self.callbacks.duplicate_tab.call3(
            &JsValue::UNDEFINED,
            &JsValue::from(source),
            &JsValue::from(id),
            &JsValue::from_str(&body),
        ) {
            self.tab(id)
                .expect("Duplicated request tab")
                .update(cx, |tab, cx| {
                    tab.set_request_loading(false, cx);
                    tab.finish_request_error(
                        format!("Could not duplicate request body: {error:?}"),
                        Vec::new(),
                        window,
                        cx,
                    );
                });
        }
    }

    fn close_tab(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.remove_tab(id, true, window, cx);
    }

    fn remove_tab(&mut self, id: u32, remember: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        self.tabs
            .remove(index)
            .notify_closed(&self.callbacks.close_tab, remember, cx);
        if self.tabs.is_empty() {
            self.add_tab(window, cx);
        } else if self.active_tab == id {
            self.select_tab(self.tabs[index.saturating_sub(1)].id, cx);
        }
        cx.notify();
    }

    fn close_tabs_except(
        &mut self,
        keep: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if keep.is_some_and(|id| !self.tabs.iter().any(|tab| tab.id == id)) {
            return;
        }
        if self
            .tabs
            .iter()
            .any(|tab| Some(tab.id) != keep && tab.archiving)
        {
            return;
        }
        self.tabs.retain(|tab| {
            if Some(tab.id) == keep {
                return true;
            }
            tab.notify_closed(&self.callbacks.close_tab, true, cx);
            false
        });
        if let Some(tab) = self.tabs.first() {
            self.activate_request_tab(tab.id, window, cx);
        } else {
            self.add_tab(window, cx);
        }
    }

    fn archive_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        if tab.archiving || tab.client.read(cx).send_disabled() {
            return;
        }
        let client = tab.client.read(cx);
        let payload = serde_json::to_string(&ArchivedRequest {
            request: client.request_snapshot(cx),
            name: Some(tab.display_name()),
            dates: client.dates,
        })
        .expect("Serialize archived request");
        let text = client
            .body_textarea()
            .map(|field| field.read(cx).value())
            .unwrap_or_default();
        tab.archiving = true;
        tab.client.update(cx, |client, cx| {
            client.archiving = true;
            cx.notify();
        });
        if let Err(error) = self.callbacks.archive_tab.call3(
            &JsValue::UNDEFINED,
            &JsValue::from(id),
            &JsValue::from_str(&payload),
            &JsValue::from_str(&text),
        ) {
            tab.archiving = false;
            tab.client.update(cx, |client, cx| {
                client.archiving = false;
                client.error = Some(format!("Could not archive request: {error:?}"));
                cx.notify();
            });
        }
        cx.notify();
    }

    pub(super) fn finish_archive(
        &mut self,
        id: u32,
        error: String,
        archive_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if error.is_empty() {
            if let Some(index) = self.tab_index(id) {
                self.tabs[index].archive_id = Some(archive_id.into());
            }
            self.close_tab(id, window, cx);
            if let Some(archive) = &self.saved_requests
                && archive.read(cx).list() != RequestList::Search
            {
                let entries = self.saved_entries(archive.read(cx).list(), cx);
                archive.update(cx, |archive, cx| archive.reload(entries, cx));
            }
        } else if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.archiving = false;
            tab.client.update(cx, |client, cx| {
                client.archiving = false;
                client.error = Some(format!("Could not archive request: {error}"));
                cx.notify();
            });
            cx.notify();
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette::get(cx);
        let chrome = palette.toolbar;
        let border = palette.separator;
        let radius = cx.theme().radius;
        let foreground = workspace_tab_foreground();
        let tab_style = ButtonCustomVariant::new(cx).foreground(foreground);
        let url_font = cx.theme().mono_font_family.clone();
        let tab_slots = self.tab_slots(window);
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family(cx.theme().font_family.clone())
            .text_color(palette.foreground)
            .child(self.tab_drag_events(cx))
            .child(
                Toolbar::new("http-client-toolbar")
                    .bg(chrome)
                    .border_b_1()
                    .border_color(border)
                    .content(
                        action_button("http-client-search", cx)
                            .with_size(Size::Small)
                            .icon(Icon::default().data(include_bytes!("../../../assets/icons/search.svg")))
                            .tooltip("Search requests")
                            .accessibility_label("Search requests")
                            .on_click(cx.listener(|this, _, window, cx| this.open_saved_requests(RequestList::Search, window, cx))),
                    )
                    .content(
                        action_button("http-client-history", cx)
                            .with_size(Size::Small)
                            .icon(Icon::default().data(include_bytes!("../../../assets/icons/history.svg")))
                            .tooltip("Request history")
                            .accessibility_label("Request history")
                            .on_click(cx.listener(|this, _, window, cx| this.open_saved_requests(RequestList::History, window, cx))),
                    )
                    .content(
                        action_button("http-client-archive", cx)
                            .with_size(Size::Small)
                            .child(gpui_kit::img(self.archive_icon.clone()).size_4())
                            .tooltip("Archived requests")
                            .accessibility_label("Archived requests")
                            .on_click(cx.listener(|this, _, window, cx| this.open_saved_requests(RequestList::Archive, window, cx))),
                    )
                    .content(div().flex_1())
                    .content(self.pane_layout_button(window, cx))
                    .content(
                        action_button("reset-tab-colors", cx)
                            .with_size(Size::Small)
                            .child(gpui_kit::img(self.colors_icon.clone()).size_3p5())
                            .tooltip("Reset tab colors")
                            .accessibility_label("Reset tab colors")
                            .on_click(cx.listener(|this, _, _, cx| this.reset_tab_colors(cx))),
                    )
                    .content(
                        action_button("http-client-settings", cx)
                            .with_size(Size::Small)
                            .icon(Icon::default().data(include_bytes!("../../../assets/icons/settings.svg")))
                            .tooltip("Settings")
                            .accessibility_label("Settings")
                            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
                    )
                    .content(
                        action_button("http-client-overflow", cx)
                            .with_size(Size::Small)
                            .icon(
                                Icon::default().data(include_bytes!(
                                    "../../../assets/icons/more-vertical.svg"
                                )),
                            )
                            .tooltip("More actions")
                            .accessibility_label("More actions")
                            .dropdown_menu_with_anchor(Anchor::TopRight, |menu, _, _| {
                                menu.with_size(Size::Small)
                                    .item(PopupMenuItem::new("No actions yet").disabled(true))
                            }),
                    ),
            )
            .child(
                div()
                    .id("http-client-tabs")
                    .flex()
                    .items_end()
                    .flex_none()
                    .h_9()
                    .px(rems(TAB_STRIP_PADDING))
                    .gap(rems(TAB_STRIP_PADDING))
                    .bg(chrome)
                    .child(
                        action_button("new-request-tab", cx)
                            .with_size(Size::Small)
                            .flex_none()
                            .w(rems(NEW_TAB_WIDTH))
                            .mb_1()
                            .icon(
                                Icon::default()
                                    .data(include_bytes!("../../../assets/icons/open-new-tab.svg"))
                                    .text_color(palette.icon),
                            )
                            .tooltip("New request tab")
                            .accessibility_label("New request tab")
                            .on_click(cx.listener(|this, _, window, cx| this.add_tab(window, cx))),
                    )
                    .child(
                        div()
                            .id("request-workspace-tabs")
                            .role(Role::TabList)
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .gap(rems(TAB_GAP))
                            .children(tab_slots.into_iter().map(|slot| {
                                let tab = &self.tabs[slot.index];
                                let id = tab.id;
                                let index = id as usize;
                                let slot_left = slot.left;
                                let compact = slot.width < window.rem_size() * 3.5;
                                let drag = self.tab_drag.as_ref().filter(|drag| drag.moved && drag.id == id);
                                let position = transition_with_status(
                                    ElementId::from(("workspace-tab-position", index)),
                                    drag.map_or(slot_left, |drag| drag.left),
                                    Transition::new(if drag.is_some() { Duration::ZERO } else { WORKSPACE_TAB_SLIDE }),
                                    window,
                                    cx,
                                );
                                tab.displayed_left.set(position.value);
                                let raised = drag.is_some()
                                    || (self.raised_tab == Some(id) && position.status == MotionStatus::Running);
                                let selected = self.active_tab == id;
                                let client = tab.client.read(cx);
                                let background = client.tab_color.background();
                                let url = client.url.read(cx).value();
                                let name = tab.display_name();
                                let owner = cx.weak_entity();
                                let tab_menu = move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
                                    Self::tab_menu(&owner, id, menu, window, cx)
                                };
                                let header = div()
                                    .id(("request-workspace-tab-frame", index))
                                    .relative()
                                    .size_full()
                                    .left(position.value - slot_left)
                                    .rounded_tl(radius)
                                    .rounded_tr(radius)
                                    .bg(background)
                                    .child(Button::new(("request-workspace-tab", index))
                                    .custom(
                                        tab_style.hover(background.opacity(0.8)).active(background),
                                    )
                                    .rounded(ButtonRounded::None)
                                    .rounded_tl(radius)
                                    .rounded_tr(radius)
                                    .h_8()
                                    .w_full()
                                    .px_2()
                                    .when(compact, |button| button.p_0().tooltip(name.clone()))
                                    .when(!compact, |button| button.pr_6())
                                    .cursor(if drag.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                                    .role(Role::Tab)
                                    .selected(selected)
                                    .accessibility_label(if url.is_empty() {
                                        name.to_string()
                                    } else {
                                        format!("{name}, {url}")
                                    })
                                    .when(!compact, |button| button.child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .line_height(rems(0.75))
                                            .child(
                                                div()
                                                    .h_3()
                                                    .text_size(rems(0.625))
                                                    .truncate()
                                                    .when(selected, |title| title.font_semibold())
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .h_3()
                                                    .font_family(url_font.clone())
                                                    .text_size(rems(0.5625))
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis_start()
                                                    .child(url),
                                            ),
                                    ))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.select_tab(id, cx)),
                                    )
                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &gpui_kit::MouseDownEvent, _, _| {
                                        this.start_tab_drag(id, event.position);
                                    })))
                                    .child(
                                        div().absolute().right_0().top_1().child(
                                            Button::new(("request-tab-menu", index))
                                                .custom(tab_style.hover(foreground.opacity(0.12)))
                                                .h_6().w_5().p_0()
                                                .when(compact, |button| button.w(rems(0.875)))
                                                .cursor_pointer()
                                                .icon(
                                                    Icon::default()
                                                        .data(include_bytes!("../../../assets/icons/more-vertical.svg"))
                                                        .with_size(Size::Size(px(11.0))),
                                                )
                                                .tooltip("Tab actions")
                                                .accessibility_label("Tab actions")
                                                .dropdown_menu_with_anchor(Anchor::TopRight, tab_menu.clone()),
                                        ),
                                    )
                                    .context_menu(tab_menu);
                                div()
                                    .relative()
                                    .flex_none()
                                    .w(slot.width)
                                    .h_8()
                                    .child(if raised {
                                        deferred(header).into_any_element()
                                    } else {
                                        header.into_any_element()
                                    })
                            })),
                    ),
            )
            .child(self.tab(self.active_tab).expect("Active request tab"))
            .children(self.settings_dialog.clone())
            .children(self.saved_requests.clone())
            .children(self.tab_rename.clone())
    }
}

fn format_byte_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", units[unit])
}

fn exchange_header() -> Div {
    div().flex_none().flex().items_center().h(px(30.)).mb_2()
}

fn segment_button(id: impl Into<ElementId>, selected: bool, cx: &App) -> Button {
    let palette = palette::get(cx);
    let style = ButtonCustomVariant::new(cx)
        .foreground(palette.ui_foreground)
        .hover(palette.hover)
        .active(palette.active);
    Button::new(id)
        .custom(if selected {
            style
                .active(cx.theme().tab_active)
                .foreground(cx.theme().tab_active_foreground)
        } else {
            style
        })
        .with_size(Size::Small)
        .cursor_pointer()
        .rounded(ButtonRounded::Small)
        .role(Role::Tab)
        .selected(selected)
}

fn detail(name: &str, value: &str) -> impl IntoElement + use<> {
    div()
        .flex()
        .gap_4()
        .px_3()
        .py_2()
        .text_sm()
        .child(div().flex_none().w_32().child(name.to_owned()))
        .child(div().min_w_0().flex_1().child(value.to_owned()))
}

fn timeline_row(label: Div, time: impl IntoElement, cumulative: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_none()
        .gap_3()
        .px_3()
        .py_0p5()
        .cursor(CursorStyle::IBeam)
        .child(label.flex_1().min_w_0())
        .child(
            div()
                .flex_none()
                .w_20()
                .max_w(relative(0.26))
                .flex()
                .justify_end()
                .text_left()
                .child(div().min_w_0().child(time)),
        )
        .child(
            div()
                .flex_none()
                .w(rems(9.0))
                .max_w(relative(0.30))
                .flex()
                .justify_end()
                .text_left()
                .child(div().min_w_0().child(cumulative)),
        )
}
