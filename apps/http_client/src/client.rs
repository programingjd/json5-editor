use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui_kit::base::{
    MotionStatus, StyledExt as _, TextSelection, TextSelectionHandle, TextSelectionRegistration,
    TextSelectionRun, Transition, UnfocusedCursorExt as _,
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
    Action, Along, Anchor, AnyElement, App, AppContext as _, Axis, BorderStyle, Bounds,
    ClipboardItem, Context, Corners, CursorStyle, DispatchPhase, Div, DragMoveEvent, Edges,
    Element, ElementId, EmptyView, Entity, FocusHandle, Focusable as _, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding,
    KeyDownEvent, LayoutId, MouseButton, MouseMoveEvent, MouseUpEvent, NoAction, PaintQuad,
    ParentElement as _, Pixels, Point, Render, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, StyledText, Subscription,
    TextLayout, TextStyleRefinement, WeakEntity, Window, accesskit::Role, canvas, deferred, div,
    prelude::FluentBuilder as _, px, relative, rems, transparent_black,
};
use js_sys::Function;
use serde::{Deserialize, Serialize};
use wasm_bindgen::JsValue;

use crate::{
    DETAIL_PANE_MAX_WIDTH_REMS,
    archive::{
        ArchiveConfirmDialog, RequestDates, RequestList, SavedRequestEntry, SavedRequestPreview,
        SavedRequestsPane,
    },
    body_toolbar::{BodyAction, toolbar_button_style},
    buttons::{
        ARCHIVE_ICON, action_button, busy_spinner, checked_menu_item, field_button,
        field_button_icon, field_button_label, small_icon,
    },
    curl::{CurlBody, CurlRequest, CurlShell, format_curl},
    curl_import::{ParsedCurlRequest, parse_curl},
    info_dialogs::{InfoDialog, InfoDialogPage, is_mac_platform},
    palette,
    query::url_with_default_scheme,
    request_defaults::{
        RequestDefaults, RequestDefaultsDialog, SettingInheritance, convert_json_control,
        minimize_json_control, request_settings_controls, set_timeout_input, timeout_input,
        timeout_seconds,
    },
    request_fields::{RequestFields, SavedField, SavedHeaders},
    request_tags::{
        PopoverAnchor, RequestTag, TagCatalog, TagColorPicker, TagCreator, normalize_hex_color,
        parse_tag_color, tag_foreground,
    },
    response_cookies::ResponseCookies,
    response_headers::ResponseHeaders,
    search_panel::{EditorSearchPanel, ReplaceAllRequest},
    tags_view::{OpenTabRecord, TagGroup, TagsView, build_tag_groups},
    timeline_foregrounds,
    transfer_dialogs::{
        ExportDialog, ImportDialog, ImportMode, ImportResult, ImportSummary, TransferActivity,
        TransferBusyOverlay, TransferDialog,
    },
    tree_sitter_highlighter::{ParseSnapshot, SyntaxEditHandler, TreeSitterHighlighter},
    workspace_tab_foreground,
    workspace_tabs::{
        NEW_TAB_WIDTH, TAB_GAP, TAB_STRIP_PADDING, TabColor, TabSlot, default_tab_name,
        duplicate_tab_name, visible_tab_slots,
    },
};

const EDIT_ICON: &[u8] = include_bytes!("../../../assets/icons/edit.svg");
const PALETTE_ICON: &[u8] = include_bytes!("../../../assets/icons/palette.svg");
const MORE_VERTICAL_ICON: &[u8] = include_bytes!("../../../assets/icons/more-vertical.svg");
const PLUS_ICON: &[u8] = include_bytes!("../../../assets/icons/plus.svg");
const DELETE_ICON: &[u8] = include_bytes!("../../../assets/icons/delete.svg");
const CHECK_ICON: &[u8] = include_bytes!("../../../assets/icons/check.svg");
const OPEN_NEW_TAB_ICON: &[u8] = include_bytes!("../../../assets/icons/open-new-tab.svg");
const EXTERNAL_LINK_ICON: &[u8] = include_bytes!("../../../assets/icons/external-link.svg");

const RESPONSE_TABS: &[&str] = &["Response", "Headers", "Cookies", "Timeline"];
const DEFAULT_REQUEST_FRACTION: f32 = 0.515;
const MIN_PANE_FRACTION: f32 = 0.2;
const STACKED_PANES_BREAKPOINT: Pixels = px(700.);
const PANE_SPACING_REMS: f32 = 0.5;
const REQUEST_PANE_CONTEXT: &str = "HttpRequestPane";
const TIMELINE_CONTEXT: &str = "ResponseTimeline";

gpui_kit::actions!(
    http_client,
    [
        SendRequest,
        OpenBodyReplace,
        NextBodySearchMatch,
        PreviousBodySearchMatch,
        OpenBodyFile,
        DownloadBodyFile,
        RepairBodyDocument,
        IndentBodyDocument,
        ConvertBodyToJson,
        CollapseAllBodyScopes,
        ExpandAllBodyScopes,
        CollapseChildBodyScopes,
        ExpandChildBodyScopes,
        DuplicateBodySelection,
    ]
);

fn accelerator(cx: &mut App, key: &str, action: impl Action + Clone, context: &str) {
    // GPUI displays the last matching binding in menus. Prefer the modifier
    // for the browser's platform while keeping both accelerators available.
    let modifiers = if is_mac_platform() {
        ["ctrl", "cmd"]
    } else {
        ["cmd", "ctrl"]
    };
    let bindings = modifiers.map(|modifier| {
        KeyBinding::load(
            &format!("{modifier}-{key}"),
            Box::new(action.clone()),
            Some(
                gpui_kit::KeyBindingContextPredicate::parse(context)
                    .expect("valid key context")
                    .into(),
            ),
            false,
            None,
            cx,
        )
        .expect("valid accelerator")
    });
    cx.bind_keys(bindings);
}

pub(super) fn bind_keys(cx: &mut App) {
    use gpui_kit::base::input::*;

    accelerator(cx, "f", Search, "JsonBodyEditor");
    accelerator(cx, "r", OpenBodyReplace, "JsonBodyEditor");
    accelerator(cx, "o", OpenBodyFile, "JsonBodyEditor");
    accelerator(cx, "s", DownloadBodyFile, "JsonBodyEditor");
    accelerator(cx, "b", RepairBodyDocument, "JsonBodyEditor");
    accelerator(cx, "i", IndentBodyDocument, "JsonBodyEditor");
    accelerator(cx, "j", ConvertBodyToJson, "JsonBodyEditor");
    accelerator(cx, "shift--", CollapseAllBodyScopes, "JsonBodyEditor");
    accelerator(cx, "shift-+", ExpandAllBodyScopes, "JsonBodyEditor");
    accelerator(cx, "-", CollapseChildBodyScopes, "JsonBodyEditor");
    accelerator(cx, "+", ExpandChildBodyScopes, "JsonBodyEditor");
    accelerator(cx, "shift-_", CollapseAllBodyScopes, "JsonBodyEditor");
    accelerator(cx, "_", CollapseAllBodyScopes, "JsonBodyEditor");
    accelerator(cx, "shift-=", ExpandAllBodyScopes, "JsonBodyEditor");
    accelerator(cx, "=", ExpandChildBodyScopes, "JsonBodyEditor");
    accelerator(cx, "d", DuplicateBodySelection, "JsonBodyDocument");
    cx.bind_keys([
        KeyBinding::new("f3", NextBodySearchMatch, Some("JsonBodyEditor")),
        KeyBinding::new("shift-f3", PreviousBodySearchMatch, Some("JsonBodyEditor")),
    ]);

    accelerator(cx, "k", Cut, "Input");
    accelerator(cx, "u", Paste, "Input");
    accelerator(cx, "a", SelectAll, "Input");
    accelerator(cx, "c", Copy, "Input");
    accelerator(cx, "x", Cut, "Input");
    accelerator(cx, "v", Paste, "Input");
    accelerator(cx, "v", Paste, "RequestCookies");
    accelerator(cx, "u", Paste, "RequestCookies");
    accelerator(cx, "z", Undo, "Input");
    accelerator(cx, "y", Redo, "Input");
    accelerator(cx, "shift-z", Redo, "Input");
    accelerator(
        cx,
        "enter",
        Enter {
            secondary: true,
            shift: false,
        },
        "Input",
    );
    accelerator(
        cx,
        "shift-enter",
        Enter {
            secondary: true,
            shift: true,
        },
        "SearchField",
    );
    accelerator(cx, "[", NoAction, "Input");
    accelerator(cx, "]", NoAction, "Input");
    cx.bind_keys([
        KeyBinding::new("alt-shift-up", AddCursorAbove, Some("Input")),
        KeyBinding::new("alt-shift-down", AddCursorBelow, Some("Input")),
        KeyBinding::new("escape", Escape, Some("JsonBodyEditor")),
    ]);

    if is_mac_platform() {
        cx.bind_keys([
            KeyBinding::new("cmd-left", MoveHome, Some("Input")),
            KeyBinding::new("cmd-right", MoveEnd, Some("Input")),
            KeyBinding::new("cmd-up", MoveToStart, Some("Input")),
            KeyBinding::new("cmd-down", MoveToEnd, Some("Input")),
            KeyBinding::new("cmd-home", MoveToStart, Some("Input")),
            KeyBinding::new("cmd-end", MoveToEnd, Some("Input")),
            KeyBinding::new("cmd-shift-left", SelectToStartOfLine, Some("Input")),
            KeyBinding::new("cmd-shift-right", SelectToEndOfLine, Some("Input")),
            KeyBinding::new("cmd-shift-up", SelectToStart, Some("Input")),
            KeyBinding::new("cmd-shift-down", SelectToEnd, Some("Input")),
            KeyBinding::new("cmd-shift-home", SelectToStart, Some("Input")),
            KeyBinding::new("cmd-shift-end", SelectToEnd, Some("Input")),
            KeyBinding::new("alt-left", MoveToPreviousWord, Some("Input")),
            KeyBinding::new("alt-right", MoveToNextWord, Some("Input")),
            KeyBinding::new("alt-shift-left", SelectToPreviousWordStart, Some("Input")),
            KeyBinding::new("alt-shift-right", SelectToNextWordEnd, Some("Input")),
            KeyBinding::new("alt-backspace", DeleteToPreviousWordStart, Some("Input")),
            KeyBinding::new("alt-delete", DeleteToNextWordEnd, Some("Input")),
            KeyBinding::new("cmd-backspace", DeleteToBeginningOfLine, Some("Input")),
            KeyBinding::new("cmd-delete", DeleteToEndOfLine, Some("Input")),
            KeyBinding::new("cmd-alt-up", AddCursorAbove, Some("Input")),
            KeyBinding::new("cmd-alt-down", AddCursorBelow, Some("Input")),
        ]);
    }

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
    Cookies,
    Settings,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BodyFormat {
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

    pub(super) fn content_type(self) -> Option<&'static str> {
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
    pub(super) import_curl: Function,
    pub(super) list_saved_requests: Function,
    pub(super) restore_saved_request: Function,
    pub(super) delete_saved_request: Function,
    pub(super) preview_saved_request: Function,
    pub(super) export_requests: Function,
    pub(super) pick_import_file: Function,
    pub(super) apply_import: Function,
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
    #[serde(default)]
    minimize_json_on_send: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub(super) enum HttpMethod {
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

    pub(super) fn label(self) -> &'static str {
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<RequestTag>,
    #[serde(flatten)]
    dates: RequestDates,
}

enum RequestSource {
    Preview(Preview),
    Archive {
        request: Request,
        tags: Vec<RequestTag>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    params: Vec<SavedField>,
    headers: SavedHeaders,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cookies: Vec<SavedField>,
    body_format: BodyFormat,
    timeout_seconds: Option<u32>,
    timeout_inherited: bool,
    follow_redirects: bool,
    follow_redirects_inherited: bool,
    #[serde(default)]
    convert_json_on_send: Option<bool>,
    #[serde(default)]
    minimize_json_on_send: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<RequestTag>,
    url_encoded: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    url_encoded_rows: Vec<SavedField>,
    multipart: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    multipart_rows: Vec<SavedField>,
    text: String,
    selected_panel: RequestTab,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(
    inline_js = "export function random_uuid() { return crypto.randomUUID(); }"
)]
extern "C" {
    fn random_uuid() -> String;
}

#[cfg(not(target_arch = "wasm32"))]
fn random_uuid() -> String {
    static NEXT_UUID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT_UUID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("00000000-0000-4000-8000-{n:012x}")
}

pub(super) fn new_request_uuid() -> SharedString {
    random_uuid().into()
}

fn resolve_tab_uuid(raw: Option<SharedString>) -> SharedString {
    raw.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| SharedString::from(trimmed.to_owned()))
    })
    .unwrap_or_else(new_request_uuid)
}

#[derive(Deserialize, Serialize)]
pub(super) struct SavedTab {
    id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uuid: Option<SharedString>,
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
    #[serde(default)]
    active_tab: Option<u32>,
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
    assert_eq!(saved.active_tab, Some(0));
    assert_eq!(saved.next_tab_color(), TabColor::sequence(0));
    saved.next_tab_color = Some(7);
    let restored: OpenTabs = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    assert_eq!(restored.active_tab, Some(0));
    assert_eq!(restored.next_tab_color(), TabColor::sequence(7));

    let empty: OpenTabs = serde_json::from_str(r#"{"active_tab":null,"tabs":[]}"#).unwrap();
    assert_eq!(empty.active_tab, None);
    let empty_restored: OpenTabs =
        serde_json::from_str(&serde_json::to_string(&empty).unwrap()).unwrap();
    assert_eq!(empty_restored.active_tab, None);
}

fn next_open_tab_id(active_tab: Option<u32>, ids: impl IntoIterator<Item = u32>) -> Option<u32> {
    let mut seen = std::collections::HashSet::new();
    let mut max = 0;
    for id in ids {
        if id >= u32::MAX - 1 || !seen.insert(id) {
            return None;
        }
        max = max.max(id);
    }
    if seen.is_empty() {
        return active_tab.is_none().then_some(0);
    }
    active_tab.filter(|id| seen.contains(id)).map(|_| max + 1)
}

#[cfg(test)]
#[test]
fn restored_tabs_allocate_after_the_largest_id_and_require_a_valid_selection() {
    assert_eq!(next_open_tab_id(Some(2), [7, 2, 4]), Some(8));
    assert_eq!(next_open_tab_id(Some(3), [7, 2, 4]), None);
    assert_eq!(next_open_tab_id(Some(2), [7, 2, 7]), None);
    assert_eq!(next_open_tab_id(Some(0), []), None);
    assert_eq!(next_open_tab_id(None, []), Some(0));
    assert_eq!(next_open_tab_id(None, [0]), None);
    assert_eq!(next_open_tab_id(Some(u32::MAX), [u32::MAX]), None);
}

#[cfg(test)]
#[test]
fn saved_tab_uuid_round_trips_and_backfills_blank_values() {
    let raw = r#"{"id":2,"uuid":"tab-uuid-2","name":null,"color":1,"request":{"method":"GET","url":"https://example.com","params":[],"headers":{"rows":[],"dismissed":[]},"cookies":[],"body_format":"no_body","timeout_seconds":null,"timeout_inherited":true,"follow_redirects":true,"follow_redirects_inherited":true,"url_encoded":"","multipart":"","text":"","selected_panel":"body"}}"#;
    let saved: SavedTab = serde_json::from_str(raw).unwrap();
    assert_eq!(saved.uuid.as_deref(), Some("tab-uuid-2"));
    let serialized = serde_json::to_value(&saved).unwrap();
    assert_eq!(serialized["uuid"], "tab-uuid-2");

    let legacy_raw = raw.replace(r#""uuid":"tab-uuid-2","#, "");
    let legacy: SavedTab = serde_json::from_str(&legacy_raw).unwrap();
    assert_eq!(legacy.uuid, None);
    assert!(serde_json::to_value(&legacy).unwrap().get("uuid").is_none());

    let resolved_blank = resolve_tab_uuid(Some("   ".into()));
    assert!(!resolved_blank.is_empty());
    assert_ne!(resolved_blank, resolve_tab_uuid(None));
    assert_eq!(resolve_tab_uuid(Some(" keep-me ".into())), "keep-me");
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

impl Response {
    fn is_html(&self) -> bool {
        is_html_content_type(&self.headers)
    }
}

fn is_html_content_type(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .is_some_and(|(_, value)| {
            let mime = value.split(';').next().unwrap_or("").trim();
            mime.eq_ignore_ascii_case("text/html")
                || mime.eq_ignore_ascii_case("application/xhtml+xml")
        })
}

#[cfg(test)]
#[test]
fn detects_html_and_xhtml_response_headers() {
    let header = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
    assert!(is_html_content_type(&header("Content-Type", "text/html")));
    assert!(is_html_content_type(&header(
        "content-type",
        "TEXT/HTML; charset=UTF-8"
    )));
    assert!(is_html_content_type(&header(
        "Content-Type",
        "application/xhtml+xml; charset=utf-8"
    )));
    assert!(!is_html_content_type(&header("Content-Type", "text/plain")));
    assert!(!is_html_content_type(&header(
        "Content-Type",
        "application/json"
    )));
    assert!(!is_html_content_type(&[]));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BodyRunningAction {
    Indent,
    Convert,
    Repair,
    ReplaceAll,
}

impl BodyRunningAction {
    fn wire_name(self) -> &'static str {
        match self {
            Self::Indent => "indent",
            Self::Convert => "convert",
            Self::Repair => "repair",
            Self::ReplaceAll => "replace-all",
        }
    }

    fn status_label(self) -> &'static str {
        match self {
            Self::Indent => "Indenting body…",
            Self::Convert => "Converting to JSON…",
            Self::Repair => "Repairing JSON…",
            Self::ReplaceAll => "Replacing all matches…",
        }
    }

    fn stale_error(self) -> &'static str {
        match self {
            Self::Indent => "Body changed during indentation. Try again.",
            Self::Convert => "Body changed during conversion. Try again.",
            Self::Repair => "Body changed during repair. Try again.",
            Self::ReplaceAll => "Body changed during replace all. Try again.",
        }
    }
}

struct PendingBodyAction {
    kind: BodyRunningAction,
    revision: u32,
    bytes: Vec<u8>,
    selection_start: usize,
    selection_end: usize,
    query: String,
    replacement: String,
    case_insensitive: bool,
    regex_mode: bool,
    preserve_case: bool,
}

struct JsonBody {
    focus: FocusHandle,
    editor: Entity<EditorState>,
    search: Entity<EditorSearchPanel>,
    syntax: Rc<RefCell<ParseSnapshot>>,
    preparation: Option<(u32, InputPreparation)>,
    active_action: Option<BodyRunningAction>,
    pending_action: Option<PendingBodyAction>,
    selection_reversed: bool,
    error: Option<SharedString>,
}

impl JsonBody {
    fn is_busy(&self) -> bool {
        self.active_action.is_some()
    }

    fn new(on_edit: Option<SyntaxEditHandler>, window: &mut Window, cx: &mut App) -> Self {
        let editable = on_edit.is_some();
        let focus = cx.focus_handle();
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
            focus,
            editor,
            search,
            syntax,
            preparation: None,
            active_action: None,
            pending_action: None,
            selection_reversed: false,
            error: None,
        }
    }

    fn install_syntax(
        &self,
        editor: &mut EditorState,
        highlights: Vec<u32>,
        folds: &[u32],
        brackets: Vec<u32>,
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
            .readonly(response || loading || self.is_busy())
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

pub(super) fn should_reduce_motion(cx: &App) -> bool {
    cx.reduce_motion() || prefers_reduced_motion()
}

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
        .child(busy_spinner(
            "request-paste-busy-spinner",
            px(14.),
            palette.ui_foreground,
            cx,
        ))
        .into_any_element()
}

struct InlineTextEdit {
    input: Entity<InputState>,
    previous_focus: Option<FocusHandle>,
    _subscription: Subscription,
}

impl InlineTextEdit {
    fn new(
        value: SharedString,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<HttpClient>,
        on_blur: impl Fn(&mut HttpClient, &mut Window, &mut Context<HttpClient>) + 'static,
    ) -> Self {
        let previous_focus = window.focused(cx);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value)
        });
        let focus = input.read(cx).focus_handle(cx);
        let field = input.downgrade();
        window.on_next_frame(move |window, cx| {
            focus.focus(window, cx);
            let _ = field.update(cx, |input, cx| input.select_all(window, cx));
        });
        let subscription = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            if matches!(event, InputEvent::Blur) {
                on_blur(this, window, cx);
            }
        });
        Self {
            input,
            previous_focus,
            _subscription: subscription,
        }
    }

    fn restore_focus(&self, fallback: &FocusHandle, window: &mut Window, cx: &mut App) {
        self.previous_focus
            .as_ref()
            .unwrap_or(fallback)
            .focus(window, cx);
    }
}

struct RequestTagItem {
    id: u64,
    tag: RequestTag,
}

pub(super) struct HttpClient {
    workspace: WeakEntity<Workspace>,
    tag_catalog: Entity<TagCatalog>,
    name: Option<SharedString>,
    name_edit: Option<InlineTextEdit>,
    tags: Vec<RequestTagItem>,
    next_tag_id: u64,
    tag_rename: Option<(u64, InlineTextEdit)>,
    tag_color_picker: Option<u64>,
    tag_color_picker_epoch: u64,
    tag_creator_epoch: u64,
    dates: RequestDates,
    method: HttpMethod,
    url: Entity<InputState>,
    request: JsonBody,
    body_format: BodyFormat,
    url_encoded_body: Entity<RequestFields>,
    multipart_body: Entity<RequestFields>,
    text_body: Entity<TextareaState>,
    binary_file: Option<(SharedString, SharedString)>,
    binary_focus: FocusHandle,
    binary_drop_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    binary_drag_over: bool,
    pick_binary: Function,
    clear_binary: Function,
    params: Entity<RequestFields>,
    headers: Entity<RequestFields>,
    cookies: Entity<RequestFields>,
    defaults: RequestDefaults,
    timeout: Entity<InputState>,
    timeout_enabled: bool,
    timeout_inherited: bool,
    follow_redirects: bool,
    follow_redirects_inherited: bool,
    convert_json_on_send: Option<bool>,
    minimize_json_on_send: Option<bool>,
    response_body: JsonBody,
    response_headers: Entity<ResponseHeaders>,
    response_cookies: Entity<ResponseCookies>,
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
    _tag_catalog_subscription: Subscription,
}

impl HttpClient {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        tab_id: u32,
        workspace: WeakEntity<Workspace>,
        tag_catalog: Entity<TagCatalog>,
        name: Option<SharedString>,
        callbacks: &ClientCallbacks,
        source: RequestSource,
        defaults: &RequestDefaults,
        pane_layout: Entity<PaneLayout>,
        tab_color: TabColor,
    ) -> Self {
        let mut session = None;
        let mut convert_json_on_send = None;
        let mut minimize_json_on_send = None;
        let mut initial_tags = Vec::new();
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
                RequestSource::Archive {
                    request,
                    tags,
                    text,
                    ..
                } => {
                    convert_json_on_send = request.convert_json_on_send;
                    minimize_json_on_send = request.minimize_json_on_send;
                    initial_tags = tags;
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
                    minimize_json_on_send = saved.minimize_json_on_send;
                    initial_tags = saved.tags.clone();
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
        let drafts_loading = session.is_some();
        let (
            saved_params,
            saved_headers,
            saved_cookies,
            saved_url_encoded_rows,
            saved_multipart_rows,
            timeout_inherited,
            follow_redirects_inherited,
            request_tab,
            drafts,
        ) = session.map_or(
            (
                Vec::new(),
                None,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                !restored,
                !restored,
                RequestTab::Body,
                None,
            ),
            |saved| {
                (
                    saved.params,
                    Some(saved.headers),
                    saved.cookies,
                    saved.url_encoded_rows,
                    saved.multipart_rows,
                    saved.timeout_inherited,
                    saved.follow_redirects_inherited,
                    saved.selected_panel,
                    Some((saved.url_encoded, saved.multipart, saved.text)),
                )
            },
        );
        let params = cx.new(|cx| {
            if saved_params.is_empty() {
                RequestFields::query(url.clone(), window, cx)
            } else {
                RequestFields::restore_query(url.clone(), saved_params, window, cx)
            }
        });
        let headers = cx.new(|cx| {
            if let Some(saved) = saved_headers {
                RequestFields::restore_headers(defaults, saved, window, cx)
            } else if restored {
                RequestFields::restored_headers(defaults, &header_text, window, cx)
            } else {
                RequestFields::request_headers(defaults, &header_text, window, cx)
            }
        });
        let cookies = cx.new(|cx| {
            if saved_cookies.is_empty() {
                RequestFields::cookies(headers.clone(), window, cx)
            } else {
                RequestFields::restore_cookies(headers.clone(), saved_cookies, window, cx)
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
        let response_cookies = cx.new(|cx| ResponseCookies::new(&[], window, cx));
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
        let owner_for_replace = cx.weak_entity();
        request.search.update(cx, |search, _| {
            search.set_replace_all_handler(move |req, window, cx| {
                let _ = owner_for_replace.update(cx, |this, cx| {
                    this.start_request_action(BodyRunningAction::ReplaceAll, Some(req), window, cx);
                });
            });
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
        let mut next_tag_id = 0u64;
        let tags = {
            let catalog = tag_catalog.read(cx);
            initial_tags
                .into_iter()
                .map(|mut tag| {
                    if let Some(color) = catalog
                        .color_for(&tag.name)
                        .or_else(|| normalize_hex_color(&tag.color))
                    {
                        tag.color = color;
                    }
                    let id = next_tag_id;
                    next_tag_id += 1;
                    RequestTagItem { id, tag }
                })
                .collect()
        };
        let tag_catalog_subscription = cx.observe(&tag_catalog, |this, catalog, cx| {
            this.sync_tag_colors(&catalog, cx);
        });
        let pane_layout_subscription = cx.observe(&pane_layout, |_, _, cx| cx.notify());
        Self {
            workspace,
            tag_catalog,
            name,
            name_edit: None,
            tags,
            next_tag_id,
            tag_rename: None,
            tag_color_picker: None,
            tag_color_picker_epoch: 0,
            tag_creator_epoch: 0,
            method,
            url,
            request,
            body_format,
            url_encoded_body: cx
                .new(|cx| RequestFields::url_encoded(&url_encoded, saved_url_encoded_rows, window, cx)),
            multipart_body: cx
                .new(|cx| RequestFields::multipart(&multipart, saved_multipart_rows, window, cx)),
            text_body: cx.new(|cx| TextareaState::new(window, cx).default_value(plain_text)),
            binary_file: None,
            binary_focus: cx.focus_handle(),
            binary_drop_bounds: Rc::default(),
            binary_drag_over: false,
            pick_binary: callbacks.pick_binary.clone(),
            clear_binary: callbacks.clear_binary.clone(),
            params,
            headers,
            cookies,
            defaults: defaults.clone(),
            timeout,
            timeout_enabled: timeout_seconds.is_some(),
            timeout_inherited,
            follow_redirects,
            follow_redirects_inherited,
            convert_json_on_send,
            minimize_json_on_send,
            dates,
            response_body,
            response_headers,
            response_cookies,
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
            _tag_catalog_subscription: tag_catalog_subscription,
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
        let text_body = self.body_text(cx);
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
            minimize_json_on_send: Some(self.minimizes_json_on_send()),
        }
    }

    fn converts_json_on_send(&self) -> bool {
        self.convert_json_on_send
            .unwrap_or(self.defaults.convert_json_on_send)
    }

    fn minimizes_json_on_send(&self) -> bool {
        self.minimize_json_on_send
            .unwrap_or(self.defaults.minimize_json_on_send)
    }

    fn save_request(&self, cx: &App) -> SavedRequest {
        SavedRequest {
            dates: self.dates,
            method: self.method,
            url: self.url.read(cx).value().to_string(),
            params: self.params.read(cx).save_fields_if_disabled(cx),
            headers: self.headers.read(cx).save_headers(cx),
            cookies: self.cookies.read(cx).save_fields_if_disabled(cx),
            body_format: self.body_format,
            timeout_seconds: timeout_seconds(&self.timeout, self.timeout_enabled, cx),
            timeout_inherited: self.timeout_inherited,
            follow_redirects: self.follow_redirects,
            follow_redirects_inherited: self.follow_redirects_inherited,
            convert_json_on_send: self.convert_json_on_send,
            minimize_json_on_send: self.minimize_json_on_send,
            tags: self.saved_tags(),
            url_encoded: self.url_encoded_body.read(cx).form_text(cx),
            url_encoded_rows: self.url_encoded_body.read(cx).save_fields_if_disabled(cx),
            multipart: self.multipart_body.read(cx).form_text(cx),
            multipart_rows: self.multipart_body.read(cx).save_fields_if_disabled(cx),
            text: self.text_body.read(cx).value().to_string(),
            selected_panel: self.request_tab,
        }
    }

    pub(super) fn display_name(&self) -> SharedString {
        self.name
            .clone()
            .unwrap_or_else(|| default_tab_name(self.tab_id))
    }

    fn saved_tags(&self) -> Vec<RequestTag> {
        self.tags.iter().map(|item| item.tag.clone()).collect()
    }

    fn commit_inline_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_name_edit(true, false, window, cx);
        self.finish_tag_rename(true, false, window, cx);
    }

    fn notify_workspace(&self, cx: &mut App) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |_, cx| cx.notify());
        }
    }

    fn begin_name_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archiving || self.name_edit.is_some() {
            return;
        }
        self.finish_tag_rename(true, false, window, cx);
        self.tag_color_picker = None;
        let current = self.display_name();
        self.name_edit = Some(InlineTextEdit::new(
            current,
            "Request name",
            window,
            cx,
            |this, window, cx| this.finish_name_edit(true, false, window, cx),
        ));
        cx.notify();
    }

    fn finish_name_edit(
        &mut self,
        apply: bool,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.name_edit.take() else {
            return;
        };
        if apply {
            let trimmed = edit.input.read(cx).value().trim().to_owned();
            let next = (!trimmed.is_empty() && trimmed != default_tab_name(self.tab_id))
                .then(|| SharedString::from(trimmed));
            if self.name != next {
                self.name = next;
                self.notify_workspace(cx);
            }
        }
        if restore_focus {
            edit.restore_focus(&self.url.read(cx).focus_handle(cx), window, cx);
        }
        cx.notify();
    }

    fn sync_tag_colors(&mut self, catalog: &Entity<TagCatalog>, cx: &mut Context<Self>) {
        let changed = {
            let catalog = catalog.read(cx);
            let mut changed = false;
            for item in &mut self.tags {
                if let Some(color) = catalog.color_for(&item.tag.name)
                    && !item.tag.color.eq_ignore_ascii_case(&color)
                {
                    item.tag.color = color;
                    changed = true;
                }
            }
            changed
        };
        if changed {
            cx.notify();
        }
    }

    fn add_tag(&mut self, tag: RequestTag, cx: &mut Context<Self>) {
        let name = tag.name.trim();
        if name.is_empty()
            || self
                .tags
                .iter()
                .any(|existing| existing.tag.name.eq_ignore_ascii_case(name))
        {
            return;
        }
        let normalized = if let Some(existing) = self.tag_catalog.read(cx).find(name).cloned() {
            existing
        } else {
            let color = normalize_hex_color(&tag.color).unwrap_or_else(|| {
                let attached = self.saved_tags();
                self.tag_catalog.read(cx).next_default_color(&attached)
            });
            let created = RequestTag {
                name: name.to_owned().into(),
                color,
            };
            self.tag_catalog
                .update(cx, |catalog, cx| catalog.remember(&created, cx));
            created
        };
        let id = self.next_tag_id;
        self.next_tag_id += 1;
        self.tags.push(RequestTagItem {
            id,
            tag: normalized,
        });
        cx.notify();
    }

    fn begin_tag_rename(&mut self, tag_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_inline_edits(window, cx);
        self.tag_color_picker = None;
        let Some(current) = self
            .tags
            .iter()
            .find(|item| item.id == tag_id)
            .map(|item| item.tag.name.clone())
        else {
            return;
        };
        self.tag_rename = Some((
            tag_id,
            InlineTextEdit::new(current, "Tag name", window, cx, |this, window, cx| {
                this.finish_tag_rename(true, false, window, cx);
            }),
        ));
        cx.notify();
    }

    fn finish_tag_rename(
        &mut self,
        apply: bool,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((tag_id, edit)) = self.tag_rename.take() else {
            return;
        };
        let mut renamed = false;
        if apply {
            let trimmed = edit.input.read(cx).value().trim().to_owned();
            let duplicate = !trimmed.is_empty()
                && self
                    .tags
                    .iter()
                    .any(|item| item.id != tag_id && item.tag.name.eq_ignore_ascii_case(&trimmed));
            if !trimmed.is_empty() && !duplicate {
                let existing = self.tag_catalog.read(cx).find(&trimmed).cloned();
                let mut register = None;
                if let Some(item) = self.tags.iter_mut().find(|item| item.id == tag_id) {
                    let same_tag = item.tag.name.eq_ignore_ascii_case(&trimmed);
                    if !same_tag && let Some(existing) = existing {
                        item.tag = existing;
                        renamed = true;
                    } else if item.tag.name.as_ref() != trimmed {
                        item.tag.name = trimmed.into();
                        register = Some(item.tag.clone());
                        renamed = true;
                    }
                }
                if let Some(updated) = register {
                    self.tag_catalog
                        .update(cx, |catalog, cx| catalog.remember(&updated, cx));
                }
            }
        }
        if restore_focus {
            edit.restore_focus(&self.url.read(cx).focus_handle(cx), window, cx);
        }
        cx.notify();
        if renamed {
            let workspace = self.workspace.clone();
            window.defer(cx, move |_, cx| {
                if let Some(workspace) = workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| workspace.prune_unused_tags(cx));
                }
            });
        }
    }

    fn open_tag_color_picker(&mut self, tag_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_inline_edits(window, cx);
        if self.tags.iter().any(|item| item.id == tag_id) {
            self.tag_color_picker = Some(tag_id);
            self.tag_color_picker_epoch = self.tag_color_picker_epoch.wrapping_add(1);
            cx.notify();
        }
    }

    fn set_tag_color(&mut self, tag_id: u64, color: SharedString, cx: &mut Context<Self>) {
        self.tag_color_picker = None;
        if let Some(tag_name) = self
            .tags
            .iter()
            .find(|item| item.id == tag_id)
            .map(|item| item.tag.name.clone())
            && let Some(hex) = self
                .tag_catalog
                .update(cx, |catalog, cx| catalog.set_color(&tag_name, color, cx))
        {
            for item in &mut self.tags {
                if item.tag.name.eq_ignore_ascii_case(&tag_name) {
                    item.tag.color = hex.clone();
                }
            }
        }
        cx.notify();
    }

    fn delete_tag(&mut self, tag_id: u64, cx: &mut Context<Self>) {
        if self.tag_rename.as_ref().is_some_and(|(id, _)| *id == tag_id) {
            self.tag_rename = None;
        }
        if self.tag_color_picker == Some(tag_id) {
            self.tag_color_picker = None;
        }
        self.tags.retain(|item| item.id != tag_id);
        cx.notify();
    }

    pub(super) fn mark_request_run(&mut self) {
        self.dates.mark_run();
    }

    fn send_disabled(&self) -> bool {
        self.pending
            || self.archiving
            || (self.body_format == BodyFormat::Json
                && (self.request_loading || self.request.is_busy()))
    }

    fn curl_disabled(&self) -> bool {
        self.body_format == BodyFormat::Json && (self.request_loading || self.request.is_busy())
    }

    fn copy_as_curl(&self, shell: CurlShell, cx: &mut Context<Self>) {
        if self.curl_disabled() {
            return;
        }
        let url = self.url.read(cx).value();
        let headers = self.headers.read(cx).header_text(cx);
        let timeout_seconds = timeout_seconds(&self.timeout, self.timeout_enabled, cx);
        let json_text = if self.body_format == BodyFormat::Json {
            self.request.editor.read(cx).text().to_string()
        } else {
            String::new()
        };
        let text_body = if self.body_format == BodyFormat::Text {
            self.text_body.read(cx).value()
        } else {
            SharedString::default()
        };
        let url_encoded_body = if self.body_format == BodyFormat::UrlEncoded {
            self.url_encoded_body.read(cx).form_text(cx)
        } else {
            String::new()
        };
        let multipart_body = if self.body_format == BodyFormat::MultiPart {
            self.multipart_body.read(cx).form_text(cx)
        } else {
            String::new()
        };
        let binary_name = self
            .binary_file
            .as_ref()
            .map(|(name, _)| name.as_ref());
        let command = format_curl(
            &CurlRequest {
                method: self.method,
                url: url.as_str(),
                headers: headers.as_str(),
                follow_redirects: self.follow_redirects,
                timeout_seconds,
                body: CurlBody::from_format(
                    self.body_format,
                    &json_text,
                    self.converts_json_on_send(),
                    &text_body,
                    &url_encoded_body,
                    &multipart_body,
                    binary_name,
                ),
            },
            shell,
        );
        cx.write_to_clipboard(ClipboardItem::new_string(command));
    }

    /// Applies the parts of an imported cURL command the tab constructor cannot take.
    fn apply_curl_request(
        &mut self,
        request: &ParsedCurlRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.method = request.method;
        self.body_format = request.body_format;
        match self.body_format {
            BodyFormat::UrlEncoded => {
                self.url_encoded_body
                    .update(cx, |fields, cx| fields.set_form_text(&request.body, window, cx));
            }
            BodyFormat::MultiPart => {
                self.multipart_body
                    .update(cx, |fields, cx| fields.set_form_text(&request.body, window, cx));
            }
            BodyFormat::Text => {
                let body = request.body.clone();
                self.text_body
                    .update(cx, |field, cx| field.set_value(body, window, cx));
            }
            _ => {}
        }
        // Settings the command leaves out keep inheriting the request defaults.
        if let Some(seconds) = request.timeout_seconds {
            self.timeout_enabled = true;
            self.timeout_inherited = false;
            set_timeout_input(&self.timeout, Some(seconds), window, cx);
        }
        if let Some(follow_redirects) = request.follow_redirects {
            self.follow_redirects = follow_redirects;
            self.follow_redirects_inherited = false;
        }
        cx.notify();
    }

    fn body_text(&self, cx: &App) -> String {
        match self.body_format {
            BodyFormat::UrlEncoded => self.url_encoded_body.read(cx).form_text(cx),
            BodyFormat::MultiPart => self.multipart_body.read(cx).form_text(cx),
            BodyFormat::Text => self.text_body.read(cx).value().to_string(),
            _ => String::new(),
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
            && !self.response_cookies.read(cx).has_modal_open()
            && self
                .binary_drop_bounds
                .get()
                .is_some_and(|bounds| bounds.contains(&position))
    }

    fn accepts_binary_paste(&self, window: &Window, cx: &App) -> bool {
        self.request_tab == RequestTab::Body
            && self.body_format == BodyFormat::Binary
            && !self.response_headers.read(cx).has_modal_open()
            && !self.response_cookies.read(cx).has_modal_open()
            && self.binary_focus.contains_focused(window, cx)
    }

    fn paste_request_cookies(
        &self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.request_tab == RequestTab::Cookies
            && !self.response_headers.read(cx).has_modal_open()
            && !self.response_cookies.read(cx).has_modal_open()
            && self.cookies.read(cx).focus_handle().contains_focused(window, cx)
            && self
                .cookies
                .update(cx, |cookies, cx| cookies.paste_cookie_json(text, window, cx))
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

    fn request_json_visible(&self) -> bool {
        self.request_tab == RequestTab::Body && self.body_format == BodyFormat::Json
    }

    fn response_json_visible(&self) -> bool {
        self.response_tab == 0
            && self.response.as_ref().is_some_and(|response| {
                !self.response_loading
                    && response.bytes > 0
                    && matches!(response.format, ResponseFormat::Json)
            })
    }

    fn body_shortcut_action(&self, response: bool, key: &str, shift: bool) -> Option<BodyAction> {
        use BodyAction::*;
        match (key, shift) {
            ("f", false) => Some(Search),
            ("s", false) => Some(Download),
            ("-" | "_", true) => Some(CollapseAll),
            ("+" | "=", true) => Some(ExpandAll),
            ("-", false) => Some(CollapseScope),
            ("+" | "=", false) => Some(ExpandScope),
            ("r", false) if !response => Some(Replace),
            ("o", false) if !response => Some(Open),
            ("b", false) if !response => Some(Repair),
            ("i", false) if !response => Some(Indent),
            ("j", false) if !response => Some(Convert),
            _ => None,
        }
    }

    pub(super) fn handle_editor_shortcut(
        &mut self,
        key: &str,
        shift: bool,
        repeat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let request_focused =
            self.request_json_visible() && self.request.focus.contains_focused(window, cx);
        let response_focused = !request_focused
            && self.response_json_visible()
            && self.response_body.focus.contains_focused(window, cx);

        if request_focused || response_focused {
            let response = response_focused;
            if let Some(action) = self.body_shortcut_action(response, key, shift) {
                if !repeat {
                    self.run_body_action(response, action, window, cx);
                }
                return true;
            }
            if key == "f3" {
                if !repeat {
                    self.body(response)
                        .search
                        .update(cx, |panel, cx| panel.navigate_match(shift, cx));
                }
                return true;
            }
            if !response
                && (key, shift) == ("d", false)
                && self
                    .request
                    .editor
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            {
                if !repeat && !self.request_loading && !self.request.is_busy() {
                    self.request.editor.update(cx, |editor, cx| {
                        if editor.is_editable() {
                            editor.duplicate_selection(window, cx);
                        }
                    });
                }
                return true;
            }
            return false;
        }

        if (key, shift) == ("f", false) {
            if !repeat {
                if self.request_json_visible() {
                    self.run_body_action(false, BodyAction::Search, window, cx);
                } else if self.response_json_visible() {
                    self.run_body_action(true, BodyAction::Search, window, cx);
                }
            }
            return true;
        }

        false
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
                    preparation.byte_len() as u32,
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
        highlights: Vec<u32>,
        folds: &[u32],
        brackets: Vec<u32>,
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
        body.active_action = None;
        body.pending_action = None;
        body.editor
            .update(cx, |editor, cx| editor.set_temporarily_readonly(false, cx));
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
        self.response_cookies.update(cx, |cookies, cx| {
            cookies.set_headers(&response.headers, window, cx)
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
        highlights: Vec<u32>,
        folds: &[u32],
        brackets: Vec<u32>,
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
        if loading || body.is_busy() || (response && action.requires_editing()) {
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
                self.start_request_action(BodyRunningAction::Repair, None, window, cx);
            }
            Indent => {
                self.start_request_action(BodyRunningAction::Indent, None, window, cx);
            }
            Convert => {
                self.start_request_action(BodyRunningAction::Convert, None, window, cx);
            }
            Open | Revert | Download => {
                let name = match action {
                    Open => "open",
                    Revert => "revert",
                    Download => "download",
                    _ => unreachable!(),
                };
                body.error = None;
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

    fn start_request_action(
        &mut self,
        kind: BodyRunningAction,
        replace: Option<ReplaceAllRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.request_loading || self.request.is_busy() {
            return;
        }
        if !self.request.editor.read(cx).is_editable() {
            return;
        }
        let (bytes, selection, reversed) = {
            let state = self.request.editor.read(cx);
            (
                state.text().to_string().into_bytes(),
                state.selected_range(),
                state.is_selection_reversed(),
            )
        };
        let revision = self.request.syntax.borrow().revision;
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
        self.request.error = None;
        self.request.active_action = Some(kind);
        self.request.selection_reversed = reversed;
        self.request.pending_action = Some(PendingBodyAction {
            kind,
            revision,
            bytes,
            selection_start: selection.start,
            selection_end: selection.end,
            query,
            replacement,
            case_insensitive,
            regex_mode,
            preserve_case,
        });
        self.request
            .editor
            .update(cx, |editor, cx| editor.set_temporarily_readonly(true, cx));
        if self
            .body_action
            .call3(
                &JsValue::UNDEFINED,
                &JsValue::from(self.tab_id),
                &JsValue::from(false),
                &JsValue::from_str("run_action"),
            )
            .is_err()
        {
            self.finish_prepared_body_action(
                revision,
                false,
                false,
                0,
                false,
                0,
                0,
                "Could not start the body action.".into(),
                window,
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn take_pending_body_action(&mut self) -> JsValue {
        let Some(pending) = self.request.pending_action.take() else {
            return JsValue::NULL;
        };
        let object = js_sys::Object::new();
        let bytes = js_sys::Uint8Array::from(pending.bytes.as_slice());
        let _ = js_sys::Reflect::set(&object, &"kind".into(), &pending.kind.wire_name().into());
        let _ = js_sys::Reflect::set(&object, &"revision".into(), &pending.revision.into());
        let _ = js_sys::Reflect::set(&object, &"bytes".into(), &bytes.into());
        let _ = js_sys::Reflect::set(&object, &"width".into(), &2u32.into());
        let _ = js_sys::Reflect::set(
            &object,
            &"selectionStart".into(),
            &(pending.selection_start as u32).into(),
        );
        let _ = js_sys::Reflect::set(
            &object,
            &"selectionEnd".into(),
            &(pending.selection_end as u32).into(),
        );
        let _ = js_sys::Reflect::set(&object, &"query".into(), &pending.query.into());
        let _ = js_sys::Reflect::set(&object, &"replacement".into(), &pending.replacement.into());
        let _ = js_sys::Reflect::set(
            &object,
            &"caseInsensitive".into(),
            &pending.case_insensitive.into(),
        );
        let _ = js_sys::Reflect::set(&object, &"regexMode".into(), &pending.regex_mode.into());
        let _ = js_sys::Reflect::set(
            &object,
            &"preserveCase".into(),
            &pending.preserve_case.into(),
        );
        object.into()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_prepared_body_action(
        &mut self,
        revision: u32,
        changed: bool,
        cancelled: bool,
        prepared_id: u32,
        has_selection: bool,
        selection_start: usize,
        selection_end: usize,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(action) = self.request.active_action.take() else {
            if prepared_id != 0 {
                self.cancel_body_preparation(false, prepared_id);
            }
            return;
        };
        self.request.pending_action = None;
        self.request
            .editor
            .update(cx, |editor, cx| editor.set_temporarily_readonly(false, cx));
        let next_error = if cancelled {
            if prepared_id != 0 {
                self.cancel_body_preparation(false, prepared_id);
            }
            None
        } else if !error.is_empty() {
            if prepared_id != 0 {
                self.cancel_body_preparation(false, prepared_id);
            }
            Some(error)
        } else if self.request.syntax.borrow().revision != revision {
            if prepared_id != 0 {
                self.cancel_body_preparation(false, prepared_id);
            }
            Some(action.stale_error().to_owned())
        } else if changed {
            let prepared = self
                .request
                .preparation
                .take()
                .filter(|(id, _)| *id == prepared_id)
                .map(|(_, prep)| prep);
            match prepared {
                Some(preparation) => {
                    let selection = has_selection.then_some((
                        selection_start..selection_end,
                        self.request.selection_reversed,
                    ));
                    let applied = self.request.editor.update(cx, |editor, cx| {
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
                        Some("Could not apply the body update.".to_owned())
                    }
                }
                None => Some("Could not apply the body update.".to_owned()),
            }
        } else {
            None
        };
        if action == BodyRunningAction::ReplaceAll {
            self.request.search.update(cx, |search, cx| {
                if next_error.is_none() && !cancelled && changed {
                    search.reveal_current_match(cx);
                }
                search.focus_replacement(window, cx);
            });
        } else {
            self.request
                .editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
        self.request.error = next_error.map(Into::into);
        cx.notify();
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
        if !response && action == "convert" && body.active_action == Some(BodyRunningAction::Convert)
        {
            body.active_action = None;
            body.editor
                .update(cx, |editor, cx| editor.set_temporarily_readonly(false, cx));
            if error.is_empty() {
                if body.syntax.borrow().revision == revision {
                    body.editor.update(cx, |editor, cx| {
                        crate::cursor_preservation::apply_converted_json(
                            editor, content, window, cx,
                        );
                    });
                } else {
                    error = "Body changed during conversion. Try again.".into();
                }
            }
        }
        body.error = (!error.is_empty()).then(|| error.into());
        cx.notify();
    }

    fn request_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = palette::get(cx);
        let foreground = workspace_tab_foreground();
        let header_button_style = ButtonCustomVariant::new(cx)
            .foreground(foreground)
            .hover(foreground.opacity(0.12))
            .active(foreground.opacity(0.20));
        let owner = cx.weak_entity();
        let tab_id = self.tab_id;
        let current_color = self.tab_color;
        let archive_disabled = self.archiving || self.send_disabled();
        let rename_disabled = self.archiving;
        let curl_disabled = self.curl_disabled();

        let name_control = if let Some(edit) = &self.name_edit {
            div()
                .flex_1()
                .min_w_0()
                .h_7()
                .flex()
                .items_center()
                .bg(palette.background)
                .border_1()
                .border_color(cx.theme().border.opacity(0.65))
                .rounded_sm()
                .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                    cx.stop_propagation();
                    this.finish_name_edit(true, true, window, cx);
                }))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.finish_name_edit(false, true, window, cx);
                    }
                }))
                .child(
                    Input::new(&edit.input)
                        .with_size(Size::XSmall)
                        .appearance(false)
                        .bordered(false)
                        .font_family(cx.theme().font_family.clone())
                        .text_sm()
                        .font_semibold()
                        .aria_label("Request name")
                        .px_1p5()
                        .w_full(),
                )
                .into_any_element()
        } else {
            let name = self.display_name();
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(
                    Button::new(("request-name-field", tab_id as usize))
                        .custom(header_button_style)
                        .cursor_pointer()
                        .with_size(Size::Small)
                        .rounded(ButtonRounded::Small)
                        .h_7()
                        .px_1p5()
                        .max_w_full()
                        .min_w_0()
                        .disabled(rename_disabled)
                        .accessibility_label(format!("Request name, {name}"))
                        .tooltip("Rename request")
                        .child(div().min_w_0().truncate().text_sm().font_semibold().child(name))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.begin_name_edit(window, cx)),
                        ),
                )
                .into_any_element()
        };

        let color_owner = owner.clone();
        let archive_owner = owner.clone();
        let archive_workspace = self.workspace.clone();
        let name_row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .h(rems(1.75))
            .mb_1()
            .child(name_control)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        Button::new(("request-rename-action", tab_id as usize))
                            .custom(header_button_style)
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .rounded(ButtonRounded::Small)
                            .size_6()
                            .p_0()
                            .disabled(rename_disabled)
                            .icon(
                                Icon::default()
                                    .data(EDIT_ICON)
                                    .with_size(Size::Small)
                                    .text_color(if rename_disabled {
                                        foreground.opacity(0.45)
                                    } else {
                                        foreground
                                    }),
                            )
                            .tooltip("Rename")
                            .accessibility_label("Rename request")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.begin_name_edit(window, cx)),
                            ),
                    )
                    .child(
                        Button::new(("request-color-action", tab_id as usize))
                            .custom(header_button_style)
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .rounded(ButtonRounded::Small)
                            .size_6()
                            .p_0()
                            .icon(
                                Icon::default()
                                    .data(PALETTE_ICON)
                                    .with_size(Size::Small)
                                    .text_color(foreground),
                            )
                            .tooltip("Change color")
                            .accessibility_label("Change request color")
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                                let menu_owner = color_owner.clone();
                                TabColor::all().fold(menu.with_size(Size::Small), |menu, color| {
                                    let pick_owner = menu_owner.clone();
                                    let option = PopupMenuItem::element(move |_, _| {
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .size_3()
                                                    .rounded_sm()
                                                    .bg(color.background()),
                                            )
                                            .child(color.name())
                                    })
                                    .checked(color == current_color);
                                    let option = if color == current_color {
                                        option.icon(Icon::default().data(CHECK_ICON))
                                    } else {
                                        option
                                    };
                                    menu.item(option.on_click(move |_, _, cx| {
                                        let _ = pick_owner.update(cx, |this, cx| {
                                            if this.tab_color != color {
                                                this.tab_color = color;
                                                this.notify_workspace(cx);
                                                cx.notify();
                                            }
                                        });
                                    }))
                                })
                            }),
                    )
                    .child({
                        let curl_owner = owner.clone();
                        let trigger = Button::new(("request-curl-action", tab_id as usize))
                            .custom(header_button_style)
                            .with_size(Size::Small)
                            .rounded(ButtonRounded::Small)
                            .h_6()
                            .px_1p5()
                            .disabled(curl_disabled)
                            .when(!curl_disabled, |button| button.cursor_pointer())
                            .when(curl_disabled, |button| button.cursor_default())
                            .child(
                                div()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(rems(0.5625))
                                    .font_weight(gpui_kit::FontWeight::NORMAL)
                                    .when(curl_disabled, |label| {
                                        label.text_color(foreground.opacity(0.45))
                                    })
                                    .child("CURL"),
                            )
                            .tooltip("Copy as cURL")
                            .accessibility_label("Copy as cURL");
                        let trigger = if curl_disabled {
                            trigger.into_any_element()
                        } else {
                            trigger
                                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                                    let bash_owner = curl_owner.clone();
                                    let cmd_owner = curl_owner.clone();
                                    menu.with_size(Size::Small)
                                        .item(PopupMenuItem::new("Bash").on_click(
                                            move |_, _, cx| {
                                                let _ = bash_owner.update(cx, |this, cx| {
                                                    this.copy_as_curl(CurlShell::Bash, cx);
                                                });
                                            },
                                        ))
                                        .item(PopupMenuItem::new("cmd").on_click(
                                            move |_, _, cx| {
                                                let _ = cmd_owner.update(cx, |this, cx| {
                                                    this.copy_as_curl(CurlShell::Cmd, cx);
                                                });
                                            },
                                        ))
                                })
                                .into_any_element()
                        };
                        div()
                            .id(("request-curl-cursor", tab_id as usize))
                            .when(!curl_disabled, |el| el.cursor_pointer())
                            .when(curl_disabled, |el| el.cursor_default())
                            .child(trigger)
                            .track_unfocused_cursor()
                    })
                    .child(
                        Button::new(("request-archive-action", tab_id as usize))
                            .custom(header_button_style)
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .rounded(ButtonRounded::Small)
                            .size_6()
                            .p_0()
                            .disabled(archive_disabled)
                            .icon(
                                Icon::default()
                                    .data(ARCHIVE_ICON)
                                    .with_size(Size::Small)
                                    .text_color(if archive_disabled {
                                        foreground.opacity(0.45)
                                    } else {
                                        foreground
                                    }),
                            )
                            .tooltip("Archive")
                            .accessibility_label("Archive request")
                            .on_click(move |_, window, cx| {
                                let _ = archive_owner.update(cx, |this, cx| {
                                    this.commit_inline_edits(window, cx);
                                    this.tag_color_picker = None;
                                });
                                if let Some(workspace) = archive_workspace.upgrade() {
                                    workspace.update(cx, |workspace, cx| {
                                        workspace.request_archive_tab(tab_id, window, cx);
                                    });
                                }
                            }),
                    ),
            );

        let tag_chips = self.tags.iter().map(|item| {
            let tag_id = item.id;
            let bg = parse_tag_color(&item.tag.color);
            let fg = tag_foreground(bg);
            let chip_id = ElementId::Name(SharedString::from(format!(
                "request-tag-{tab_id}-{tag_id}"
            )));
            if let Some((_, rename_edit)) = self.tag_rename.as_ref().filter(|(id, _)| *id == tag_id)
            {
                return div()
                    .id(chip_id)
                    .h(rems(1.375))
                    .w(rems(7.0))
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_1p5()
                    .pr_0p5()
                    .bg(palette.background)
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded_sm()
                    .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                        cx.stop_propagation();
                        this.finish_tag_rename(true, true, window, cx);
                    }))
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            window.prevent_default();
                            cx.stop_propagation();
                            this.finish_tag_rename(false, true, window, cx);
                        }
                    }))
                    .child(div().size_2().flex_none().rounded_full().bg(bg))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&rename_edit.input)
                                .with_size(Size::XSmall)
                                .appearance(false)
                                .bordered(false)
                                .font_family(cx.theme().font_family.clone())
                                .aria_label("Rename tag")
                                .w_full(),
                        ),
                    )
                    .into_any_element();
            }

            let tag_label = item.tag.name.clone();
            let current_hex = item.tag.color.clone();
            let picker_open = self.tag_color_picker == Some(tag_id);
            let picker_epoch = self.tag_color_picker_epoch;
            let label_id = ElementId::Name(SharedString::from(format!(
                "request-tag-open-{tab_id}-{tag_id}"
            )));
            let menu_id = ElementId::Name(SharedString::from(format!(
                "request-tag-menu-{tab_id}-{tag_id}"
            )));
            let popover_id = ElementId::Name(SharedString::from(format!(
                "request-tag-color-{tab_id}-{tag_id}"
            )));
            let open_tag_owner = owner.clone();
            let open_tag_workspace = self.workspace.clone();
            let click_tag = tag_label.clone();
            let menu_owner = owner.clone();
            let picker_owner = owner.clone();
            let close_owner = owner.clone();

            div()
                .id(chip_id)
                .relative()
                .flex()
                .items_center()
                .gap_0p5()
                .h(rems(1.375))
                .pl_0p5()
                .pr_0p5()
                .rounded_sm()
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(fg.opacity(0.18))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w_0()
                        .child(
                            Popover::new(popover_id)
                                .anchor(Anchor::TopLeft)
                                .p_2p5()
                                .open(picker_open)
                                .trigger(PopoverAnchor::new())
                                .trigger_style(StyleRefinement::default().h_full().w_0())
                                .on_open_change(move |open, _, cx| {
                                    if !*open {
                                        let _ = close_owner.update(cx, |this, cx| {
                                            if this.tag_color_picker == Some(tag_id) {
                                                this.tag_color_picker = None;
                                                cx.notify();
                                            }
                                        });
                                    }
                                })
                                .content(move |_, window, cx| {
                                    let popover = cx.weak_entity();
                                    let owner = picker_owner.clone();
                                    let initial = current_hex.clone();
                                    let state_key = ElementId::Name(SharedString::from(format!(
                                        "tag-color-picker-{tab_id}-{tag_id}-{picker_epoch}"
                                    )));
                                    window.use_keyed_state(state_key, cx, move |window, cx| {
                                        TagColorPicker::new(
                                            initial,
                                            popover,
                                            move |hex, _, cx| {
                                                let _ = owner.update(cx, |this, cx| {
                                                    this.set_tag_color(tag_id, hex, cx);
                                                });
                                            },
                                            window,
                                            cx,
                                        )
                                    })
                                }),
                        ),
                )
                .child(
                    Button::new(label_id)
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .foreground(fg)
                                .hover(fg.opacity(0.12))
                                .active(fg.opacity(0.20)),
                        )
                        .cursor_pointer()
                        .with_size(Size::XSmall)
                        .rounded(ButtonRounded::Small)
                        .h_full()
                        .px_1p5()
                        .py_0()
                        .tooltip(format!("Show requests tagged {tag_label}"))
                        .accessibility_label(format!("View tag {tag_label}"))
                        .child(
                            div()
                                .text_xs()
                                .line_height(rems(1.0))
                                .max_w(rems(12.))
                                .truncate()
                                .child(tag_label.clone()),
                        )
                        .on_click(move |_, window, cx| {
                            let _ = open_tag_owner.update(cx, |this, cx| {
                                this.commit_inline_edits(window, cx);
                                this.tag_color_picker = None;
                            });
                            if let Some(workspace) = open_tag_workspace.upgrade() {
                                workspace.update(cx, |workspace, cx| {
                                    workspace.open_tags_view(Some(click_tag.clone()), window, cx);
                                });
                            }
                        }),
                )
                .child(
                    Button::new(menu_id)
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .foreground(fg)
                                .hover(fg.opacity(0.16))
                                .active(fg.opacity(0.24)),
                        )
                        .cursor_pointer()
                        .with_size(Size::XSmall)
                        .rounded(ButtonRounded::Small)
                        .size_4()
                        .p_0()
                        .icon(
                            Icon::default()
                                .data(MORE_VERTICAL_ICON)
                                .with_size(Size::XSmall)
                                .text_color(fg),
                        )
                        .tooltip("Tag actions")
                        .accessibility_label(format!("Actions for tag {tag_label}"))
                        .dropdown_menu_with_anchor(Anchor::TopRight, {
                            let menu_workspace = self.workspace.clone();
                            move |menu, _, _| {
                                let rename_owner = menu_owner.clone();
                                let color_owner = menu_owner.clone();
                                let delete_owner = menu_owner.clone();
                                let delete_workspace = menu_workspace.clone();
                                menu.with_size(Size::Small)
                                    .item(
                                        PopupMenuItem::new("Rename")
                                            .icon(Icon::default().data(EDIT_ICON))
                                            .on_click(move |_, window, cx| {
                                                let owner = rename_owner.clone();
                                                window.defer(cx, move |window, cx| {
                                                    let _ = owner.update(cx, |this, cx| {
                                                        this.begin_tag_rename(tag_id, window, cx);
                                                    });
                                                });
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new("Change color…")
                                            .icon(Icon::default().data(PALETTE_ICON))
                                            .on_click(move |_, window, cx| {
                                                let owner = color_owner.clone();
                                                window.defer(cx, move |window, cx| {
                                                    let _ = owner.update(cx, |this, cx| {
                                                        this.open_tag_color_picker(
                                                            tag_id, window, cx,
                                                        );
                                                    });
                                                });
                                            }),
                                    )
                                    .separator()
                                    .item(
                                        PopupMenuItem::new("Delete")
                                            .danger()
                                            .icon(Icon::default().data(DELETE_ICON))
                                            .on_click(move |_, _, cx| {
                                                let _ = delete_owner.update(cx, |this, cx| {
                                                    this.delete_tag(tag_id, cx);
                                                });
                                                if let Some(workspace) =
                                                    delete_workspace.upgrade()
                                                {
                                                    workspace.update(cx, |workspace, cx| {
                                                        workspace.prune_unused_tags(cx);
                                                    });
                                                }
                                            }),
                                    )
                            }
                        }),
                )
                .into_any_element()
        });

        let add_owner = owner.clone();
        let reset_owner = owner.clone();
        let catalog = self.tag_catalog.clone();
        let attached = self.saved_tags();
        let next_color = catalog.read(cx).next_default_color(&attached);
        let creator_epoch = self.tag_creator_epoch;
        let new_tag_popover = Popover::new(ElementId::Name(SharedString::from(format!(
            "new-request-tag-popover-{tab_id}"
        ))))
        .anchor(Anchor::TopLeft)
        .p_2()
        .trigger(
            Button::new(("new-request-tag", tab_id as usize))
                .custom(header_button_style)
                .cursor_pointer()
                .with_size(Size::XSmall)
                .rounded(ButtonRounded::Small)
                .h(rems(1.375))
                .px_1p5()
                .gap_1()
                .icon(
                    Icon::default()
                        .data(PLUS_ICON)
                        .with_size(Size::XSmall)
                        .text_color(foreground),
                )
                .label("New tag")
                .accessibility_label("New tag"),
        )
        .on_open_change(move |open, _, cx| {
            if !*open {
                let _ = reset_owner.update(cx, |this, cx| {
                    this.tag_creator_epoch = this.tag_creator_epoch.wrapping_add(1);
                    cx.notify();
                });
            }
        })
        .content(move |_, window, cx| {
            let popover = cx.weak_entity();
            let owner = add_owner.clone();
            let catalog = catalog.clone();
            let attached = attached.clone();
            let default_color = next_color.clone();
            let state_key = ElementId::Name(SharedString::from(format!(
                "tag-creator-{tab_id}-{creator_epoch}"
            )));
            window.use_keyed_state(state_key, cx, move |window, cx| {
                TagCreator::new(
                    catalog,
                    attached,
                    default_color,
                    popover,
                    move |tag, _, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.add_tag(tag, cx);
                        });
                    },
                    window,
                    cx,
                )
            })
        });

        let tags_row = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .mb_2()
            .min_h(rems(1.375))
            .children(tag_chips)
            .child(new_tag_popover);

        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(name_row)
            .child(tags_row)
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
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.request_tab = tab;
                                        if tab == RequestTab::Cookies {
                                            let focus = this.cookies.read(cx).focus_handle();
                                            window.on_next_frame(move |window, cx| {
                                                focus.focus(window, cx)
                                            });
                                        }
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
                                            "request-cookies",
                                            "Cookies",
                                            RequestTab::Cookies,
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
            RequestTab::Params => detail_pane(self.params.clone()),
            RequestTab::Headers => detail_pane(self.headers.clone()),
            RequestTab::Cookies => detail_pane(self.cookies.clone()),
            RequestTab::Settings => self.request_settings(cx).into_any_element(),
            RequestTab::Body => self.request_body_content(cx),
        }
    }

    fn request_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let convert_json = self.converts_json_on_send();
        let minimize_json = self.minimizes_json_on_send();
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
        .child(minimize_json_control(
            minimize_json,
            cx.listener(|this, _, _, cx| {
                this.minimize_json_on_send = Some(!this.minimizes_json_on_send());
                cx.notify();
            }),
            Some(SettingInheritance {
                inherited: self.minimize_json_on_send.is_none(),
                on_click: Box::new(cx.listener(|this, _, _, cx| {
                    this.minimize_json_on_send = if this.minimize_json_on_send.is_none() {
                        Some(this.minimizes_json_on_send())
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

    fn capture_body_shortcut<A: Action>(
        pane: Stateful<Div>,
        owner: WeakEntity<Self>,
        response: bool,
        action: BodyAction,
    ) -> Stateful<Div> {
        pane.capture_action(move |_: &A, window, cx| {
            cx.stop_propagation();
            let _ = owner.update(cx, |this, cx| {
                this.run_body_action(response, action, window, cx);
            });
        })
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
        let disabled = loading || body.is_busy();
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
        let revert_owner = owner.clone();
        let search = body.search.clone();
        let body_editor = body.editor.clone();
        let next_search = search.clone();
        let prev_search = search.clone();
        div()
            .id(if response {
                "response-json-body"
            } else {
                "request-json-body"
            })
            .track_focus(&body.focus)
            .key_context("JsonBodyEditor")
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .capture_action(move |_: &gpui_kit::base::input::Escape, window, cx| {
                if search.update(cx, |panel, cx| panel.dismiss(window, cx)) {
                    cx.stop_propagation();
                }
            })
            .map(|pane| {
                Self::capture_body_shortcut::<gpui_kit::base::input::Search>(
                    pane,
                    owner.clone(),
                    response,
                    Search,
                )
            })
            .capture_action(move |_: &NextBodySearchMatch, _, cx| {
                cx.stop_propagation();
                next_search.update(cx, |panel, cx| panel.navigate_match(false, cx));
            })
            .capture_action(move |_: &PreviousBodySearchMatch, _, cx| {
                cx.stop_propagation();
                prev_search.update(cx, |panel, cx| panel.navigate_match(true, cx));
            })
            .map(|pane| {
                Self::capture_body_shortcut::<DownloadBodyFile>(
                    pane,
                    owner.clone(),
                    response,
                    Download,
                )
            })
            .map(|pane| {
                Self::capture_body_shortcut::<CollapseAllBodyScopes>(
                    pane,
                    owner.clone(),
                    response,
                    CollapseAll,
                )
            })
            .map(|pane| {
                Self::capture_body_shortcut::<ExpandAllBodyScopes>(
                    pane,
                    owner.clone(),
                    response,
                    ExpandAll,
                )
            })
            .map(|pane| {
                Self::capture_body_shortcut::<CollapseChildBodyScopes>(
                    pane,
                    owner.clone(),
                    response,
                    CollapseScope,
                )
            })
            .map(|pane| {
                Self::capture_body_shortcut::<ExpandChildBodyScopes>(
                    pane,
                    owner.clone(),
                    response,
                    ExpandScope,
                )
            })
            .when(!response, |pane| {
                pane.map(|pane| {
                    Self::capture_body_shortcut::<OpenBodyReplace>(
                        pane,
                        owner.clone(),
                        false,
                        Replace,
                    )
                })
                .map(|pane| {
                    Self::capture_body_shortcut::<OpenBodyFile>(pane, owner.clone(), false, Open)
                })
                .map(|pane| {
                    Self::capture_body_shortcut::<RepairBodyDocument>(
                        pane,
                        owner.clone(),
                        false,
                        Repair,
                    )
                })
                .map(|pane| {
                    Self::capture_body_shortcut::<IndentBodyDocument>(
                        pane,
                        owner.clone(),
                        false,
                        Indent,
                    )
                })
                .map(|pane| {
                    Self::capture_body_shortcut::<ConvertBodyToJson>(
                        pane,
                        owner.clone(),
                        false,
                        Convert,
                    )
                })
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
                .content(button(Download))
                .when(!response, |toolbar| {
                    let workspace = self.workspace.clone();
                    toolbar.content(
                        action_button("request-body-overflow", cx)
                            .with_size(Size::Small)
                            .custom(toolbar_button_style(cx))
                            .icon(Icon::default().data(MORE_VERTICAL_ICON))
                            .tooltip("More actions")
                            .accessibility_label("More actions")
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                                let workspace = workspace.clone();
                                menu.with_size(Size::Small)
                                    .min_w(window.rem_size() * 9.)
                                    .item_colors(cx.theme().popover_foreground, cx.theme().selection)
                                    .item(
                                        info_menu_item(
                                            include_bytes!("../../../assets/icons/keyboard.svg"),
                                            "Keyboard Shortcuts",
                                        )
                                        .on_click(move |_, window, cx| {
                                            let _ = workspace.update(cx, |_, cx| {
                                                // Open after menu dismissal restores focus to its trigger.
                                                cx.on_next_frame(window, move |workspace, window, cx| {
                                                    workspace.open_info_dialog(
                                                        InfoDialogPage::Shortcuts,
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            });
                                        }),
                                    )
                            }),
                    )
                }),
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
            .when(body.is_busy() || loading, |pane| {
                let active_action = body.active_action;
                let cancel_callback = self.body_action.clone();
                let cancel_tab = self.tab_id;
                pane.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .child(if let Some(action) = active_action {
                            action.status_label()
                        } else {
                            "Loading body…"
                        })
                        .when(active_action.is_some(), |row| {
                            row.child(
                                crate::bordered_action_button("cancel-body-action", "Cancel", cx)
                                    .on_click(move |_, _, _| {
                                        let _ = cancel_callback.call3(
                                            &JsValue::UNDEFINED,
                                            &JsValue::from(cancel_tab),
                                            &JsValue::from(false),
                                            &JsValue::from_str("cancel_action"),
                                        );
                                    }),
                            )
                        }),
                )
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
                    .when(!response, |pane| {
                        pane.key_context("JsonBodyDocument").on_action(
                            move |_: &DuplicateBodySelection, window, cx| {
                                cx.stop_propagation();
                                if !disabled {
                                    body_editor.update(cx, |editor, cx| {
                                        if editor.is_editable() {
                                            editor.duplicate_selection(window, cx);
                                        }
                                    });
                                }
                            },
                        )
                    })
                    .child(body.render(response, loading, cx))
                    .when_some(busy_label, |pane, label| {
                        pane.child(editor_busy_spinner(label, palette, cx))
                    })
            })
    }

    fn request_body_content(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.body_format {
            BodyFormat::Json => self.json_body_content(false, cx).into_any_element(),
            BodyFormat::UrlEncoded => detail_pane(self.url_encoded_body.clone()),
            BodyFormat::MultiPart => detail_pane(self.multipart_body.clone()),
            BodyFormat::Text => Textarea::new(&self.text_body)
                .appearance(false)
                .size_full()
                .font_family(cx.theme().mono_font_family.clone())
                .aria_label("Text request body")
                .into_any_element(),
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
            {
                Some(response) => match response.format {
                    ResponseFormat::Json => self.json_body_content(true, cx).into_any_element(),
                    ResponseFormat::Text => {
                        let textarea = Textarea::new(&self.response_text)
                            .appearance(false)
                            .readonly(true)
                            .size_full()
                            .aria_label("Response text");
                        if !response.is_html() {
                            return textarea.into_any_element();
                        }
                        let (toolbar_bg, separator) = {
                            let palette = palette::get(cx);
                            (palette.toolbar, palette.separator)
                        };
                        let body_action = self.body_action.clone();
                        let tab_id = self.tab_id;
                        div()
                            .id("response-html-body")
                            .size_full()
                            .min_h_0()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                Toolbar::new("response-html-toolbar")
                                    .h_auto()
                                    .min_h_8()
                                    .flex_wrap()
                                    .bg(toolbar_bg)
                                    .border_b_1()
                                    .border_color(separator)
                                    .content(
                                        div()
                                            .id("open-html-response-cursor")
                                            .cursor_pointer()
                                            .child(
                                                action_button("open-html-response", cx)
                                                    .with_size(Size::Small)
                                                    .custom(toolbar_button_style(cx))
                                                    .icon(Icon::default().data(EXTERNAL_LINK_ICON))
                                                    .tooltip("Open in new tab")
                                                    .accessibility_label("Open in new tab")
                                                    .on_click(move |_, _, _| {
                                                        let _ = body_action.call3(
                                                            &JsValue::UNDEFINED,
                                                            &JsValue::from(tab_id),
                                                            &JsValue::from(true),
                                                            &JsValue::from_str("open_html"),
                                                        );
                                                    }),
                                            )
                                            .track_unfocused_cursor(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(textarea),
                            )
                            .into_any_element()
                    }
                    ResponseFormat::Binary => {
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
                },
                None => div().into_any_element(),
            },
            1 => self.response_headers.clone().into_any_element(),
            2 => self.response_cookies.clone().into_any_element(),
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
                    .child(self.request_header(cx))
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
                    }))
                    .track_unfocused_cursor(),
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
    uuid: SharedString,
    archive_id: Option<SharedString>,
    client: Entity<HttpClient>,
    archiving: bool,
    displayed_left: Cell<Pixels>,
    _url_subscription: Subscription,
}

impl WorkspaceTab {
    fn display_name(&self, cx: &App) -> SharedString {
        self.client.read(cx).display_name()
    }

    fn snapshot(&self, cx: &App) -> SavedTab {
        let client = self.client.read(cx);
        SavedTab {
            id: self.id,
            uuid: Some(self.uuid.clone()),
            name: client.name.clone(),
            color: client.tab_color.index(),
            archive_id: self.archive_id.clone(),
            request: client.save_request(cx),
            json_body: (!client.request_loading)
                .then(|| client.request.editor.read(cx).text().to_string()),
        }
    }

    fn notify_closed(&self, callback: &Function, remember: bool, cx: &App) {
        let should_remember = remember && self.client.read(cx).dates.has_run();
        let snapshot = if should_remember {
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

enum ArchivedEntryLookup {
    Found(SharedString),
    Missing,
    Unavailable,
}

enum PendingSavedDelete {
    Single {
        list: RequestList,
        row_id: SharedString,
        source_id: SharedString,
    },
    Clear(RequestList),
}

const WORKSPACE_TAB_SLIDE: Duration = Duration::from_millis(150);

pub(super) struct Workspace {
    tabs: Vec<WorkspaceTab>,
    next_tab_id: u32,
    next_tab_color: TabColor,
    active_tab: Option<u32>,
    tab_drag: Option<WorkspaceTabDrag>,
    raised_tab: Option<u32>,
    callbacks: ClientCallbacks,
    pane_layout: Entity<PaneLayout>,
    defaults: RequestDefaults,
    persist_request_defaults: Function,
    settings_dialog: Option<Entity<RequestDefaultsDialog>>,
    settings_previous_focus: Option<FocusHandle>,
    saved_requests: Option<Entity<SavedRequestsPane>>,
    saved_request_restore_in_progress: bool,
    saved_request_restore_tab: Option<u32>,
    saved_request_delete_in_progress: Option<PendingSavedDelete>,
    saved_requests_previous_focus: Option<FocusHandle>,
    archive_confirm: Option<Entity<ArchiveConfirmDialog>>,
    archive_confirm_previous_focus: Option<FocusHandle>,
    tags_view: Option<Entity<TagsView>>,
    tags_view_previous_focus: Option<FocusHandle>,
    info_dialog: Option<Entity<InfoDialog>>,
    info_previous_focus: Option<FocusHandle>,
    transfer_dialog: Option<TransferDialog>,
    transfer_previous_focus: Option<FocusHandle>,
    transfer_busy_overlay: Option<Entity<TransferBusyOverlay>>,
    transfer_busy_previous_focus: Option<FocusHandle>,
    export_in_progress: bool,
    import_in_progress: bool,
    sbom_url: SharedString,
    notice_url: SharedString,
    tag_catalog: Entity<TagCatalog>,
    colors_icon: Arc<gpui_kit::Image>,
    clipboard_curl: bool,
    curl_import_pending: bool,
}

impl Workspace {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        callbacks: ClientCallbacks,
        preview: Option<Preview>,
        defaults: RequestDefaults,
        persist_request_defaults: Function,
        request_tags: String,
        persist_request_tags: Function,
        sbom_url: SharedString,
        notice_url: SharedString,
    ) -> Self {
        let pane_layout = cx.new(|_| PaneLayout::Automatic);
        let tag_catalog = cx.new(|_| TagCatalog::from_storage(&request_tags, persist_request_tags));
        let (tabs, next_tab_id, next_tab_color, active_tab) = match preview {
            Some(preview) => {
                let workspace = cx.weak_entity();
                let catalog = tag_catalog.clone();
                let first_tab = cx.new(|cx| {
                    HttpClient::new(
                        window,
                        cx,
                        0,
                        workspace,
                        catalog,
                        None,
                        &callbacks,
                        RequestSource::Preview(preview),
                        &defaults,
                        pane_layout.clone(),
                        TabColor::sequence(0),
                    )
                });
                (
                    vec![WorkspaceTab {
                        id: 0,
                        uuid: new_request_uuid(),
                        archive_id: None,
                        _url_subscription: Self::subscribe_to_url(&first_tab, cx),
                        client: first_tab,
                        archiving: false,
                        displayed_left: Cell::new(px(0.)),
                    }],
                    1,
                    TabColor::sequence(1),
                    Some(0),
                )
            }
            None => (Vec::new(), 0, TabColor::sequence(0), None),
        };
        Self {
            tabs,
            next_tab_id,
            next_tab_color,
            active_tab,
            tab_drag: None,
            raised_tab: None,
            callbacks,
            pane_layout,
            defaults,
            persist_request_defaults,
            settings_dialog: None,
            settings_previous_focus: None,
            saved_requests: None,
            saved_request_restore_in_progress: false,
            saved_request_restore_tab: None,
            saved_request_delete_in_progress: None,
            saved_requests_previous_focus: None,
            archive_confirm: None,
            archive_confirm_previous_focus: None,
            tags_view: None,
            tags_view_previous_focus: None,
            info_dialog: None,
            info_previous_focus: None,
            transfer_dialog: None,
            transfer_previous_focus: None,
            transfer_busy_overlay: None,
            transfer_busy_previous_focus: None,
            export_in_progress: false,
            import_in_progress: false,
            sbom_url,
            notice_url,
            tag_catalog,
            colors_icon: Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Svg,
                include_bytes!("../../../assets/icons/colors.svg").to_vec(),
            )),
            clipboard_curl: false,
            curl_import_pending: false,
        }
    }

    fn import_curl_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let enabled = self.import_curl_enabled();
        let label = "Import cURL";
        let muted = palette::get(cx).icon.opacity(0.45);
        let mono_font = cx.theme().mono_font_family.clone();
        let workspace = cx.weak_entity();
        div()
            .id("http-client-import-curl-cursor")
            .when(enabled, |el| el.cursor_pointer())
            .when(!enabled, |el| el.cursor_default())
            .child(
                action_button("http-client-import-curl", cx)
                    .with_size(Size::Small)
                    .custom(toolbar_button_style(cx))
                    .disabled(!enabled)
                    .when(enabled, |button| button.cursor_pointer())
                    .when(!enabled, |button| button.cursor_default())
                    .child(
                        div()
                            .font_family(mono_font)
                            .text_size(rems(0.5625))
                            .when(!enabled, |label| label.text_color(muted))
                            .child("CURL"),
                    )
                    .tooltip(label)
                    .accessibility_label(label)
                    .on_click(move |_, _, cx| {
                        let _ = workspace.update(cx, |this, cx| this.request_curl_import(cx));
                    }),
            )
            .track_unfocused_cursor()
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

    fn tab_menu(
        owner: &WeakEntity<Self>,
        id: u32,
        menu: PopupMenu,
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
        let duplicate_disabled = client.request_loading;
        let any_archiving = tabs.iter().any(|tab| tab.archiving);
        let others_archiving = tabs.iter().any(|tab| tab.id != id && tab.archiving);
        let has_other_tabs = tabs.len() > 1;
        let (close_all, close_others) = (owner.clone(), owner.clone());
        let duplicate = owner.clone();
        let close = owner.clone();
        menu.with_size(Size::Small)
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
                PopupMenuItem::new("Close")
                    .disabled(archiving)
                    .on_click(move |_, _, cx| {
                        let _ = close.update(cx, |workspace, cx| workspace.close_tab(id, cx));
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

    fn has_modal(&self) -> bool {
        self.settings_dialog.is_some()
            || self.saved_requests.is_some()
            || self.archive_confirm.is_some()
            || self.tags_view.is_some()
            || self.info_dialog.is_some()
            || self.transfer_dialog.is_some()
            || self.transfer_busy_overlay.is_some()
    }

    pub(super) fn handle_editor_shortcut(
        &mut self,
        key: &str,
        shift: bool,
        repeat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.transfer_busy_overlay.is_some() {
            return true;
        }
        if self.has_modal() {
            return key == "f" && !shift;
        }
        self.active_client().is_some_and(|tab| {
            tab.update(cx, |client, cx| {
                client.handle_editor_shortcut(key, shift, repeat, window, cx)
            })
        })
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saved_requests.is_some()
            || self.archive_confirm.is_some()
            || self.tags_view.is_some()
            || self.info_dialog.is_some()
            || self.transfer_dialog.is_some()
            || self.transfer_busy_overlay.is_some()
        {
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

    fn stored_saved_entries(&self, list: RequestList) -> Result<Vec<SavedRequestEntry>, String> {
        let json = self
            .callbacks
            .list_saved_requests
            .call1(&JsValue::UNDEFINED, &JsValue::from_str(list.key()))
            .map_err(|error| format!("Could not read saved requests: {error:?}"))?
            .as_string()
            .ok_or_else(|| "Could not read saved requests.".to_owned())?;
        serde_json::from_str(&json)
            .map_err(|error| format!("Could not read saved requests: {error}"))
    }

    fn open_tab_records(&self, cx: &App) -> Vec<OpenTabRecord> {
        self.tabs
            .iter()
            .filter(|tab| Some(tab.id) != self.saved_request_restore_tab)
            .map(|tab| {
                let client = tab.client.read(cx);
                OpenTabRecord {
                    id: tab.id,
                    archive_id: tab.archive_id.clone(),
                    name: tab.display_name(cx),
                    method: client.method.label().into(),
                    url: client.url.read(cx).value().into(),
                    color: client.tab_color.background(),
                    tags: client.saved_tags(),
                    dates: client.dates,
                }
            })
            .collect()
    }

    fn prune_unused_tags_with(
        &self,
        open_tabs: &[OpenTabRecord],
        archived: &[SavedRequestEntry],
        closed_history: &[SavedRequestEntry],
        cx: &mut App,
    ) {
        let used: HashSet<String> = open_tabs
            .iter()
            .flat_map(|tab| tab.tags.iter())
            .chain(archived.iter().flat_map(|entry| entry.tags().iter()))
            .chain(closed_history.iter().flat_map(|entry| entry.tags().iter()))
            .filter_map(|tag| {
                let key = tag.name.trim().to_ascii_lowercase();
                (!key.is_empty()).then_some(key)
            })
            .collect();
        self.tag_catalog.update(cx, |catalog, cx| {
            catalog.retain_used(&used, cx);
        });
    }

    fn prune_unused_tags(&self, cx: &mut App) {
        let (Ok(archived), Ok(closed_history)) = (
            self.stored_saved_entries(RequestList::Archive),
            self.stored_saved_entries(RequestList::History),
        ) else {
            return;
        };
        let open_tabs = self.open_tab_records(cx);
        self.prune_unused_tags_with(&open_tabs, &archived, &closed_history, cx);
    }

    fn open_tab_uuids(&self) -> HashSet<&str> {
        self.tabs
            .iter()
            .filter(|tab| Some(tab.id) != self.saved_request_restore_tab)
            .map(|tab| tab.uuid.as_ref())
            .collect()
    }

    pub(super) fn load_and_prune_tag_groups(
        &mut self,
        filter_tag: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<Vec<TagGroup>, String> {
        let archived = self.stored_saved_entries(RequestList::Archive)?;
        let open_uuids = self.open_tab_uuids();
        let closed_history: Vec<_> = self
            .stored_saved_entries(RequestList::History)?
            .into_iter()
            .filter(|entry| !open_uuids.contains(entry.id()))
            .collect();
        self.remember_entry_tags(&archived, cx);
        self.remember_entry_tags(&closed_history, cx);
        let open_tabs = self.open_tab_records(cx);
        self.prune_unused_tags_with(&open_tabs, &archived, &closed_history, cx);
        let catalog = self.tag_catalog.read(cx).tags().to_vec();
        Ok(build_tag_groups(
            &catalog,
            &open_tabs,
            &archived,
            &closed_history,
            filter_tag,
        ))
    }

    fn live_archive_ids(&self) -> Option<HashSet<SharedString>> {
        self.stored_saved_entries(RequestList::Archive)
            .ok()
            .map(|entries| {
                entries
                    .into_iter()
                    .map(|entry| entry.id().to_owned().into())
                    .collect()
            })
    }

    fn saved_entries(&self, list: RequestList, cx: &App) -> Result<Vec<SavedRequestEntry>, String> {
        let mut stored = self.stored_saved_entries(list)?;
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
                    .active_tab
                    .and_then(|id| self.tab_index(id))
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
                let live_archive_ids = self.live_archive_ids();
                let open_uuids = self.open_tab_uuids();
                let mut entries = Vec::with_capacity(self.tabs.len() + stored.len());
                entries.extend(
                    self.tabs
                        .iter()
                        .filter(|tab| {
                            Some(tab.id) != self.saved_request_restore_tab
                                && tab.client.read(cx).dates.has_run()
                        })
                        .map(|tab| {
                            let client = tab.client.read(cx);
                            let archive_id = tab
                                .archive_id
                                .as_ref()
                                .filter(|id| {
                                    live_archive_ids
                                        .as_ref()
                                        .is_none_or(|ids| ids.contains(id.as_str()))
                                })
                                .cloned();
                            SavedRequestEntry::open(
                                tab.id,
                                client.method.label(),
                                client.url.read(cx).value().to_string(),
                                Some(tab.display_name(cx)),
                                archive_id,
                                client.saved_tags(),
                                client.tab_color.background(),
                                client.dates,
                            )
                        }),
                );
                if let Some(ref ids) = live_archive_ids {
                    for entry in &mut stored {
                        entry.retain_archive_id(|id| ids.contains(id));
                    }
                }
                entries.extend(
                    stored
                        .into_iter()
                        .filter(|entry| !open_uuids.contains(entry.id())),
                );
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
        &mut self,
        id: u32,
        json: &str,
        error: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.saved_requests.clone() else {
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
        if let Ok(ref entries) = result {
            self.remember_entry_tags(entries, cx);
        }
        pane.update(cx, |pane, cx| pane.finish_search(id, result, cx));
    }

    fn remember_entry_tags(&self, entries: &[SavedRequestEntry], cx: &mut App) {
        let tags: Vec<RequestTag> = entries
            .iter()
            .flat_map(|entry| entry.tags().iter().cloned())
            .collect();
        if !tags.is_empty() {
            self.tag_catalog
                .update(cx, |catalog, cx| catalog.merge(&tags, cx));
        }
    }

    fn search_results(&self, json: &str, cx: &App) -> Result<Vec<SavedRequestEntry>, String> {
        let live_archive_ids = self.live_archive_ids();
        let mut entries: Vec<SavedRequestEntry> =
            serde_json::from_str(json).map_err(|error| error.to_string())?;
        for entry in &mut entries {
            let (list, id) = entry.source();
            let (tab, open_row_id) = match list {
                RequestList::Archive => (
                    self.tabs
                        .iter()
                        .filter(|tab| tab.archive_id.as_deref() == Some(id))
                        .max_by_key(|tab| Some(tab.id) == self.active_tab),
                    None,
                ),
                RequestList::History => {
                    let tab = entry
                        .is_open()
                        .then(|| {
                            id.parse::<u32>()
                                .ok()
                                .and_then(|tab_id| self.tab_index(tab_id))
                        })
                        .flatten()
                        .map(|index| &self.tabs[index]);
                    (
                        tab,
                        tab.map(|tab| SharedString::from(format!("open:{}", tab.id))),
                    )
                }
                RequestList::Search => (None, None),
            };
            let target = tab.map(|tab| (tab.id, tab.client.read(cx).tab_color.background()));
            if list == RequestList::History
                && let Some(ref ids) = live_archive_ids
            {
                entry.retain_archive_id(|archive_id| ids.contains(archive_id));
            }
            if let Some(open_row_id) = open_row_id {
                entry.set_id(open_row_id);
            }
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
        if self.has_modal() {
            return;
        }
        let owner = cx.weak_entity();
        let entries = if list == RequestList::Search {
            Ok(Vec::new())
        } else {
            self.saved_entries(list, cx)
        };
        if let Ok(ref loaded) = entries {
            self.remember_entry_tags(loaded, cx);
        }
        self.prune_unused_tags(cx);
        let tag_catalog = self.tag_catalog.clone();
        let archive = cx.new(|cx| {
            SavedRequestsPane::new(
                owner,
                tag_catalog,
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
        if self.saved_request_delete_in_progress.is_some() {
            return;
        }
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

    pub(super) fn open_tags_view(
        &mut self,
        filter_tag: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_dialog.is_some()
            || self.archive_confirm.is_some()
            || self.info_dialog.is_some()
            || self.transfer_dialog.is_some()
            || self.transfer_busy_overlay.is_some()
            || self.saved_request_delete_in_progress.is_some()
        {
            return;
        }
        if self.saved_requests.is_some() {
            let _ = self
                .callbacks
                .list_saved_requests
                .call1(&JsValue::UNDEFINED, &JsValue::from_str("cancel_search"));
            self.saved_requests = None;
            self.tags_view_previous_focus = self.saved_requests_previous_focus.take();
        } else if self.tags_view.is_none() {
            self.tags_view_previous_focus = window.focused(cx);
        }
        let groups = self.load_and_prune_tag_groups(filter_tag.as_deref(), cx);
        let owner = cx.weak_entity();
        let tag_catalog = self.tag_catalog.clone();
        let restoring = self.saved_request_restore_in_progress;
        let view = cx.new(|cx| {
            TagsView::new(owner, tag_catalog, filter_tag, groups, restoring, cx)
        });
        let focus = view.read(cx).focus_handle(cx);
        self.tags_view = Some(view);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_tags_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tags_view = None;
        if let Some(previous) = self.tags_view_previous_focus.take() {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn open_info_dialog(
        &mut self,
        page: InfoDialogPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_dialog.is_some()
            || self.saved_requests.is_some()
            || self.archive_confirm.is_some()
            || self.tags_view.is_some()
            || self.transfer_dialog.is_some()
            || self.transfer_busy_overlay.is_some()
        {
            return;
        }
        if let Some(dialog) = &self.info_dialog {
            dialog.update(cx, |dialog, cx| dialog.set_page(page, cx));
            let focus = dialog.read(cx).focus_handle(cx);
            window.on_next_frame(move |window, cx| focus.focus(window, cx));
            return;
        }
        let owner = cx.weak_entity();
        let dialog = InfoDialog::new(
            page,
            owner,
            self.sbom_url.clone(),
            self.notice_url.clone(),
            cx,
        );
        self.info_previous_focus = window.focused(cx);
        let focus = dialog.read(cx).focus_handle(cx);
        self.info_dialog = Some(dialog);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_info_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.info_dialog = None;
        if let Some(previous) = self.info_previous_focus.take() {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn set_transfer_busy(
        &mut self,
        activity: Option<TransferActivity>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match activity {
            Some(activity) => {
                if let Some(overlay) = &self.transfer_busy_overlay {
                    overlay.update(cx, |overlay, cx| overlay.set_activity(activity, cx));
                    return;
                }
                self.transfer_busy_previous_focus = window.focused(cx);
                let overlay = cx.new(|cx| TransferBusyOverlay::new(activity, cx));
                let overlay_id = overlay.entity_id();
                let focus = overlay.read(cx).focus_handle(cx);
                self.transfer_busy_overlay = Some(overlay);
                cx.on_next_frame(window, move |workspace, window, cx| {
                    if workspace
                        .transfer_busy_overlay
                        .as_ref()
                        .is_some_and(|current| current.entity_id() == overlay_id)
                    {
                        focus.focus(window, cx);
                    }
                });
                cx.notify();
            }
            None => {
                if self.transfer_busy_overlay.take().is_some() {
                    if let Some(previous) = self.transfer_busy_previous_focus.take() {
                        previous.focus(window, cx);
                    }
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn open_export_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_modal()
            || self.export_in_progress
            || self.import_in_progress
            || self.saved_request_delete_in_progress.is_some()
        {
            return;
        }
        let sent_tab_count = self
            .tabs
            .iter()
            .filter(|tab| {
                Some(tab.id) != self.saved_request_restore_tab
                    && tab.client.read(cx).dates.has_run()
            })
            .count();
        let history_count = self
            .saved_entries(RequestList::History, cx)
            .map_or(sent_tab_count, |entries| entries.len());
        let archive_count = self
            .saved_entries(RequestList::Archive, cx)
            .map_or(0, |entries| entries.len());
        let owner = cx.weak_entity();
        let dialog = cx.new(|cx| ExportDialog::new(history_count, archive_count, owner, cx));
        self.transfer_previous_focus = window.focused(cx);
        let focus = dialog.read(cx).focus_handle(cx);
        self.transfer_dialog = Some(TransferDialog::Export(dialog));
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub(super) fn close_transfer_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.transfer_dialog, Some(TransferDialog::Import(_))) {
            self.cancel_pending_import();
        }
        self.transfer_dialog = None;
        if let Some(previous) = self.transfer_previous_focus.take() {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn export_workspace_requests(
        &mut self,
        include_history: bool,
        include_archive: bool,
        _cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !include_history && !include_archive {
            return Err("Select at least one collection to export.".into());
        }
        let payload = serde_json::json!({
            "kind": "workspace",
            "include_history": include_history,
            "include_archive": include_archive,
        });
        self.start_export(payload, "Could not export requests")
    }

    pub(super) fn export_search_results(
        &mut self,
        search_id: u32,
        row_ids: &[&str],
    ) -> Result<(), String> {
        let payload = serde_json::json!({
            "kind": "search",
            "search_id": search_id,
            "row_ids": row_ids,
        });
        self.start_export(payload, "Could not export search results")
    }

    fn start_export(&mut self, payload: serde_json::Value, failure: &str) -> Result<(), String> {
        if self.export_in_progress {
            return Err("An export is already in progress.".into());
        }
        let payload = payload.to_string();
        self.callbacks
            .export_requests
            .call1(&JsValue::UNDEFINED, &JsValue::from_str(&payload))
            .map_err(|error| format!("{failure}: {error:?}"))?;
        self.export_in_progress = true;
        Ok(())
    }

    fn cancel_pending_import(&self) {
        let _ = self.callbacks.apply_import.call2(
            &JsValue::UNDEFINED,
            &JsValue::from_str("cancel"),
            &JsValue::UNDEFINED,
        );
    }

    pub(super) fn finish_export(
        &mut self,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export_in_progress = false;
        let error = (!error.is_empty()).then_some(error);
        if let Some(TransferDialog::Export(dialog)) = self.transfer_dialog.clone() {
            if error.is_none() {
                self.close_transfer_dialog(window, cx);
            } else {
                dialog.update(cx, |dialog, cx| {
                    dialog.set_exporting(false, error.clone(), window, cx)
                });
            }
        }
        if let Some(pane) = self.saved_requests.clone() {
            pane.update(cx, |pane, cx| pane.set_export_status(false, error, cx));
        }
    }

    pub(super) fn request_import_file(&self) {
        if self.export_in_progress
            || self.import_in_progress
            || self.saved_request_restore_in_progress
            || self.saved_request_delete_in_progress.is_some()
            || self.transfer_busy_overlay.is_some()
        {
            return;
        }
        let allow_from_import_dialog =
            matches!(self.transfer_dialog, Some(TransferDialog::Import(_)));
        if self.has_modal() && !allow_from_import_dialog {
            return;
        }
        let _ = self.callbacks.pick_import_file.call0(&JsValue::UNDEFINED);
    }

    pub(super) fn open_import_dialog(
        &mut self,
        summary: ImportSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.transfer_busy_overlay.is_none()
            && let Some(TransferDialog::Import(dialog)) = self.transfer_dialog.clone()
        {
            dialog.update(cx, |dialog, cx| dialog.apply_summary(summary, window, cx));
            let focus = dialog.read(cx).focus_handle(cx);
            window.on_next_frame(move |window, cx| focus.focus(window, cx));
            return;
        }
        if self.has_modal() {
            self.cancel_pending_import();
            return;
        }
        let owner = cx.weak_entity();
        let dialog = cx.new(|cx| ImportDialog::new(summary, owner, cx));
        self.transfer_previous_focus = window.focused(cx);
        let focus = dialog.read(cx).focus_handle(cx);
        self.transfer_dialog = Some(TransferDialog::Import(dialog));
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub(super) fn apply_import(
        &mut self,
        mode: ImportMode,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.import_in_progress {
            return Err("An import is already in progress.".into());
        }
        let open_tabs = serde_json::to_string(&self.save_open_tabs(cx))
            .map_err(|error| format!("Could not read open tabs: {error}"))?;
        self.callbacks
            .apply_import
            .call2(
                &JsValue::UNDEFINED,
                &JsValue::from_str(mode.key()),
                &JsValue::from_str(&open_tabs),
            )
            .map_err(|error| format!("Could not apply import: {error:?}"))?;
        self.import_in_progress = true;
        Ok(())
    }

    pub(super) fn finish_import(
        &mut self,
        result: ImportResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.import_in_progress = false;
        if result.error.is_none() {
            if !result.imported_tags.is_empty() {
                self.tag_catalog
                    .update(cx, |catalog, cx| catalog.merge(&result.imported_tags, cx));
            }
            if result.mode == ImportMode::Replace {
                self.prune_unused_tags(cx);
            }
            self.sync_shared_storage(cx);
        }
        if let Some(TransferDialog::Import(dialog)) = self.transfer_dialog.clone() {
            dialog.update(cx, |dialog, cx| dialog.finish(result, window, cx));
        }
    }

    pub(super) fn set_tab_uuid(&mut self, tab_id: u32, uuid: String, cx: &mut Context<Self>) {
        let trimmed = uuid.trim();
        if trimmed.is_empty() {
            return;
        }
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if self
            .tabs
            .iter()
            .any(|tab| tab.id != tab_id && tab.uuid.as_ref() == trimmed)
        {
            return;
        }
        if self.tabs[index].uuid.as_ref() != trimmed {
            self.tabs[index].uuid = trimmed.to_owned().into();
            cx.notify();
        }
    }

    pub(super) fn focus_tag_tab(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab_index(id).is_some() {
            self.close_tags_view(window, cx);
            self.activate_request_tab(id, window, cx);
        }
    }

    pub(super) fn restore_saved_request(
        &mut self,
        list: RequestList,
        id: &str,
        open_tab: Option<u32>,
        expected_revision: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        if self.saved_request_restore_in_progress || self.saved_request_delete_in_progress.is_some()
        {
            return Err("A request is already being restored.".into());
        }
        if let Some(id) = open_tab {
            self.focus_saved_request_tab(id, window, cx);
            return Ok(false);
        }
        let revision = expected_revision.map_or(JsValue::UNDEFINED, JsValue::from_str);
        self.callbacks
            .restore_saved_request
            .call3(
                &JsValue::UNDEFINED,
                &JsValue::from_str(list.key()),
                &JsValue::from_str(id),
                &revision,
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

    pub(super) fn delete_saved_request(
        &mut self,
        list: RequestList,
        row_id: SharedString,
        source_id: &str,
        open_tab: Option<u32>,
        expected_revision: Option<&str>,
    ) -> Result<(), String> {
        if open_tab.is_some() {
            return Err("Close the tab before deleting it from history.".into());
        }
        if self.saved_request_delete_in_progress.is_some() || self.saved_request_restore_in_progress
        {
            return Err("Another saved request action is already in progress.".into());
        }
        let revision = expected_revision.map_or(JsValue::UNDEFINED, JsValue::from_str);
        self.callbacks
            .delete_saved_request
            .call3(
                &JsValue::UNDEFINED,
                &JsValue::from_str(list.key()),
                &JsValue::from_str(source_id),
                &revision,
            )
            .map(|_| ())
            .map_err(|error| format!("Could not delete the saved request: {error:?}"))?;
        self.saved_request_delete_in_progress = Some(PendingSavedDelete::Single {
            list,
            row_id,
            source_id: source_id.to_owned().into(),
        });
        Ok(())
    }

    pub(super) fn clear_saved_requests(&mut self, list: RequestList) -> Result<(), String> {
        if !matches!(list, RequestList::Archive | RequestList::History) {
            return Err("Only archive or history lists can be cleared.".into());
        }
        if self.saved_request_delete_in_progress.is_some() || self.saved_request_restore_in_progress
        {
            return Err("Another saved request action is already in progress.".into());
        }
        let open_uuids = if list == RequestList::History {
            let uuids: Vec<&str> = self.open_tab_uuids().into_iter().collect();
            let json = serde_json::to_string(&uuids).map_err(|error| error.to_string())?;
            JsValue::from_str(&json)
        } else {
            JsValue::UNDEFINED
        };
        self.callbacks
            .delete_saved_request
            .call3(
                &JsValue::UNDEFINED,
                &JsValue::from_str(list.key()),
                &JsValue::UNDEFINED,
                &open_uuids,
            )
            .map(|_| ())
            .map_err(|error| format!("Could not clear the saved requests: {error:?}"))?;
        self.saved_request_delete_in_progress = Some(PendingSavedDelete::Clear(list));
        Ok(())
    }

    pub(super) fn finish_saved_request_delete(
        &mut self,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = self.saved_request_delete_in_progress.take();
        if error.is_empty() {
            match pending {
                Some(PendingSavedDelete::Single {
                    list,
                    row_id,
                    source_id,
                }) => {
                    if list == RequestList::Archive {
                        for tab in &mut self.tabs {
                            if tab.archive_id.as_deref() == Some(source_id.as_ref()) {
                                tab.archive_id = None;
                            }
                        }
                    }
                    self.prune_unused_tags(cx);
                    if let Some(archive) = &self.saved_requests {
                        archive.update(cx, |archive, cx| {
                            archive.finish_delete(
                                Some((&row_id, list, source_id.as_ref())),
                                None,
                                window,
                                cx,
                            );
                        });
                    }
                }
                Some(PendingSavedDelete::Clear(list)) => {
                    if list == RequestList::Archive {
                        for tab in &mut self.tabs {
                            tab.archive_id = None;
                        }
                    }
                    self.prune_unused_tags(cx);
                    if let Some(archive) = &self.saved_requests {
                        archive.update(cx, |archive, cx| {
                            archive.finish_clear(list, window, cx);
                        });
                    }
                }
                None => {}
            }
        } else if let Some(archive) = &self.saved_requests {
            archive.update(cx, |archive, cx| {
                archive.finish_delete(None, Some(error), window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn preview_saved_request(
        &self,
        list: RequestList,
        id: &str,
        open_tab: Option<u32>,
        expected_revision: Option<&str>,
        search_id: Option<u32>,
        cx: &App,
    ) -> Result<SavedRequestPreview, String> {
        let snapshot = if search_id.is_none() {
            open_tab
                .and_then(|id| self.tab_index(id))
                .map_or(JsValue::UNDEFINED, |index| {
                    let json = serde_json::to_string(&self.tabs[index].snapshot(cx))
                        .expect("Serialize request preview");
                    JsValue::from_str(&json)
                })
        } else {
            JsValue::UNDEFINED
        };
        let options = if expected_revision.is_some() || search_id.is_some() || open_tab.is_some() {
            JsValue::from_str(
                &serde_json::json!({
                    "expected_revision": expected_revision,
                    "search_id": search_id,
                    "open_tab": open_tab,
                })
                .to_string(),
            )
        } else {
            JsValue::UNDEFINED
        };
        let json = self
            .callbacks
            .preview_saved_request
            .call4(
                &JsValue::UNDEFINED,
                &JsValue::from_str(list.key()),
                &JsValue::from_str(id),
                &snapshot,
                &options,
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
        let tags = archived.tags;
        self.tag_catalog
            .update(cx, |catalog, cx| catalog.merge(&tags, cx));
        let id = self.insert_tab(
            RequestSource::Archive {
                request: archived.request,
                tags,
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
        mut saved: SavedTab,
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
        let existing_uuids: HashSet<&str> = self.tabs.iter().map(|tab| tab.uuid.as_ref()).collect();
        if saved
            .uuid
            .as_deref()
            .map(str::trim)
            .filter(|uuid| !uuid.is_empty())
            .is_none_or(|uuid| existing_uuids.contains(uuid))
        {
            saved.uuid = Some(new_request_uuid());
        }
        self.tag_catalog
            .update(cx, |catalog, cx| catalog.merge(&saved.request.tags, cx));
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
            if self.saved_requests.is_some() {
                self.close_saved_requests(window, cx);
            }
            if self.tags_view.is_some() {
                self.close_tags_view(window, cx);
            }
            if let Some(id) = tab_id.filter(|id| self.tab(*id).is_some()) {
                self.activate_request_tab(id, window, cx);
            }
        } else {
            if let Some(id) = tab_id {
                self.remove_tab(id, false, cx);
            }
            if let Some(archive) = &self.saved_requests {
                archive.update(cx, |archive, cx| {
                    archive.set_restore_status(false, Some(error.clone()), cx)
                });
            }
            if let Some(view) = &self.tags_view {
                view.update(cx, |view, cx| view.set_restore_status(false, Some(error), cx));
            }
        }
    }

    pub(super) fn tab(&self, id: u32) -> Option<Entity<HttpClient>> {
        self.tabs
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| tab.client.clone())
    }

    fn active_client(&self) -> Option<Entity<HttpClient>> {
        self.active_tab.and_then(|id| self.tab(id))
    }

    pub(super) fn selected_response_text(&self, window: &mut Window, cx: &mut App) -> String {
        if self.has_modal() {
            return String::new();
        }
        let Some(client) = self.active_client() else {
            return String::new();
        };
        let (response_tab, headers, cookies) = {
            let tab = client.read(cx);
            (
                tab.response_tab,
                tab.response_headers.clone(),
                tab.response_cookies.clone(),
            )
        };
        match response_tab {
            1 => headers.update(cx, |headers, cx| headers.selected_text(window, cx)),
            2 => cookies.update(cx, |cookies, cx| cookies.selected_text(window, cx)),
            3 => client.update(cx, |tab, cx| tab.timeline.selected_text(window, cx)),
            _ => String::new(),
        }
    }

    pub(super) fn binary_drop_tab(&self, position: Point<Pixels>, cx: &App) -> Option<u32> {
        if self.has_modal() {
            return None;
        }
        let id = self.active_tab?;
        let client = self.tab(id)?;
        client
            .read(cx)
            .accepts_binary_drop(position, cx)
            .then_some(id)
    }

    pub(super) fn binary_paste_tab(&self, window: &Window, cx: &App) -> Option<u32> {
        if self.has_modal() {
            return None;
        }
        let id = self.active_tab?;
        let client = self.tab(id)?;
        client
            .read(cx)
            .accepts_binary_paste(window, cx)
            .then_some(id)
    }

    pub(super) fn paste_request_cookies(
        &self,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if self.has_modal() {
            return false;
        }
        self.active_client().is_some_and(|client| {
            client.update(cx, |client, cx| {
                client.paste_request_cookies(text, window, cx)
            })
        })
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
        self.active_tab = Some(id);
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
            self.active_tab
                .and_then(|id| self.tab_index(id))
                .unwrap_or(0),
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
        let tab = self.create_tab(id, new_request_uuid(), name, color, source, window, cx);
        self.tabs.insert(0, tab);
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn create_tab(
        &self,
        id: u32,
        uuid: SharedString,
        name: Option<SharedString>,
        color: TabColor,
        source: RequestSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WorkspaceTab {
        let workspace = cx.weak_entity();
        let catalog = self.tag_catalog.clone();
        let tab = cx.new(|cx| {
            HttpClient::new(
                window,
                cx,
                id,
                workspace,
                catalog,
                name,
                &self.callbacks,
                source,
                &self.defaults,
                self.pane_layout.clone(),
                color,
            )
        });
        WorkspaceTab {
            id,
            uuid,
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
            resolve_tab_uuid(saved.uuid),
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
                    Some(tab.id) != self.saved_request_restore_tab || Some(tab.id) == self.active_tab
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
        let restored_tags: Vec<RequestTag> = saved
            .tabs
            .iter()
            .flat_map(|tab| tab.request.tags.iter().cloned())
            .collect();
        self.tag_catalog
            .update(cx, |catalog, cx| catalog.merge(&restored_tags, cx));
        let mut seen_uuids = HashSet::new();
        self.tabs = saved
            .tabs
            .into_iter()
            .map(|mut saved_tab| {
                let mut uuid = resolve_tab_uuid(saved_tab.uuid.take());
                while !seen_uuids.insert(uuid.clone()) {
                    uuid = new_request_uuid();
                }
                saved_tab.uuid = Some(uuid);
                self.restore_saved_tab(saved_tab, window, cx)
            })
            .collect();
        self.tab_drag = None;
        self.raised_tab = None;
        if let Some(active_tab) = saved.active_tab {
            self.select_tab(active_tab, cx);
        } else {
            self.active_tab = None;
            cx.notify();
        }
        self.prune_unused_tags(cx);
        true
    }

    fn activate_request_tab(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.select_tab(id, cx);
        if !self.has_modal() && let Some(tab) = self.tab(id) {
            tab.read(cx).url.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    fn add_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.insert_tab(RequestSource::Preview(Preview::default()), None, window, cx);
        self.activate_request_tab(id, window, cx);
        self.load_request_body(id, "", window, cx);
    }

    /// Hands a new tab its JSON editor body. JS defers the load until the caller unwinds.
    fn load_request_body(
        &mut self,
        id: u32,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.callbacks.load_request.call2(
            &JsValue::UNDEFINED,
            &JsValue::from(id),
            &JsValue::from_str(body),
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

    pub(super) fn set_clipboard_curl(&mut self, available: bool, cx: &mut Context<Self>) -> bool {
        if self.clipboard_curl != available {
            self.clipboard_curl = available;
            cx.notify();
            true
        } else {
            false
        }
    }

    fn import_curl_enabled(&self) -> bool {
        self.clipboard_curl && !self.curl_import_pending
    }

    /// Asks JS for the clipboard text. It answers through `import_curl`.
    fn request_curl_import(&mut self, cx: &mut Context<Self>) {
        if !self.import_curl_enabled() {
            return;
        }
        self.curl_import_pending = true;
        if let Err(error) = self.callbacks.import_curl.call0(&JsValue::UNDEFINED) {
            self.curl_import_pending = false;
            self.report_curl_import_error(&format!("Could not read the clipboard: {error:?}"), cx);
        }
        cx.notify();
    }

    fn report_curl_import_error(&mut self, error: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_client() {
            tab.update(cx, |tab, cx| {
                tab.error = Some(format!("Could not import cURL: {error}"));
                cx.notify();
            });
        }
    }

    pub(super) fn import_curl(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<u32, String> {
        self.curl_import_pending = false;
        cx.notify();
        let request = parse_curl(text).inspect_err(|error| {
            self.report_curl_import_error(error, cx);
        })?;
        let id = self.insert_tab(
            RequestSource::Preview(Preview {
                url: request.url.clone(),
                headers: request.header_text(),
                response: None,
            }),
            None,
            window,
            cx,
        );
        if let Some(tab) = self.tab(id) {
            tab.update(cx, |tab, cx| tab.apply_curl_request(&request, window, cx));
        }
        self.activate_request_tab(id, window, cx);
        let body = if request.body_format == BodyFormat::Json {
            request.body.as_str()
        } else {
            ""
        };
        self.load_request_body(id, body, window, cx);
        Ok(id)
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
            &tab.display_name(cx),
            self.tabs.iter().map(|tab| tab.display_name(cx)),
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

    fn close_tab(&mut self, id: u32, cx: &mut Context<Self>) {
        self.remove_tab(id, true, cx);
    }

    fn remove_tab(&mut self, id: u32, remember: bool, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        self.tabs
            .remove(index)
            .notify_closed(&self.callbacks.close_tab, remember, cx);
        if self.tabs.is_empty() {
            self.active_tab = None;
            self.tab_drag = None;
            self.raised_tab = None;
        } else if self.active_tab == Some(id) {
            self.select_tab(self.tabs[index.saturating_sub(1)].id, cx);
        }
        self.prune_unused_tags(cx);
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
            self.active_tab = None;
            self.tab_drag = None;
            self.raised_tab = None;
            cx.notify();
        }
        self.prune_unused_tags(cx);
    }

    fn lookup_archived_entry(&self, archive_id: &str) -> ArchivedEntryLookup {
        let Ok(value) = self
            .callbacks
            .list_saved_requests
            .call1(&JsValue::UNDEFINED, &JsValue::from_str(RequestList::Archive.key()))
        else {
            return ArchivedEntryLookup::Unavailable;
        };
        let Some(json) = value.as_string() else {
            return ArchivedEntryLookup::Unavailable;
        };
        let Ok(entries) = serde_json::from_str::<Vec<SavedRequestEntry>>(&json) else {
            return ArchivedEntryLookup::Unavailable;
        };
        match entries.iter().find(|entry| entry.id() == archive_id) {
            Some(entry) => {
                ArchivedEntryLookup::Found(entry.revision().unwrap_or("").to_owned().into())
            }
            None => ArchivedEntryLookup::Missing,
        }
    }

    pub(super) fn request_archive_tab(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_modal() {
            return;
        }
        let Some(index) = self.tab_index(id) else {
            return;
        };
        if self.tabs[index].archiving || self.tabs[index].client.read(cx).send_disabled() {
            return;
        }
        if let Some(archive_id) = self.tabs[index].archive_id.clone() {
            let expected_revision = match self.lookup_archived_entry(&archive_id) {
                ArchivedEntryLookup::Found(revision) => Some(revision),
                ArchivedEntryLookup::Unavailable => None,
                ArchivedEntryLookup::Missing => {
                    self.tabs[index].archive_id = None;
                    self.archive_tab(id, None, cx);
                    return;
                }
            };
            let request_name = self.tabs[index].display_name(cx);
            let owner = cx.weak_entity();
            let dialog = cx.new(|cx| {
                ArchiveConfirmDialog::new(id, archive_id, expected_revision, request_name, owner, cx)
            });
            self.archive_confirm_previous_focus = window.focused(cx);
            let focus = dialog.read(cx).focus_handle(cx);
            self.archive_confirm = Some(dialog);
            window.on_next_frame(move |window, cx| focus.focus(window, cx));
            cx.notify();
            return;
        }
        self.archive_tab(id, None, cx);
    }

    pub(super) fn close_archive_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.archive_confirm = None;
        if let Some(previous) = self.archive_confirm_previous_focus.take() {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn confirm_archive_tab(
        &mut self,
        id: u32,
        replace_target: Option<(SharedString, Option<SharedString>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_archive_confirm(window, cx);
        self.archive_tab(id, replace_target, cx);
    }

    pub(super) fn archive_tab(
        &mut self,
        id: u32,
        replace_target: Option<(SharedString, Option<SharedString>)>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        if tab.archiving || tab.client.read(cx).send_disabled() {
            return;
        }
        let client = tab.client.read(cx);
        let payload = serde_json::to_string(&ArchivedRequest {
            request: client.request_snapshot(cx),
            name: Some(client.display_name()),
            tags: client.saved_tags(),
            dates: client.dates,
        })
        .expect("Serialize archived request");
        let text = client.body_text(cx);
        tab.archiving = true;
        tab.client.update(cx, |client, cx| {
            client.archiving = true;
            cx.notify();
        });
        let (replace_arg, revision_arg) = match replace_target {
            Some((replace_id, expected_revision)) => (
                JsValue::from_str(&replace_id),
                expected_revision
                    .as_deref()
                    .map_or(JsValue::UNDEFINED, JsValue::from_str),
            ),
            None => (JsValue::UNDEFINED, JsValue::UNDEFINED),
        };
        let args: js_sys::Array = [
            JsValue::from(id),
            JsValue::from_str(&payload),
            JsValue::from_str(&text),
            replace_arg,
            revision_arg,
        ]
        .into_iter()
        .collect();
        if let Err(error) = self.callbacks.archive_tab.apply(&JsValue::UNDEFINED, &args) {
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
        cx: &mut Context<Self>,
    ) {
        if error.is_empty() {
            if let Some(index) = self.tab_index(id) {
                self.tabs[index].archive_id = Some(archive_id.into());
            }
            self.close_tab(id, cx);
            if let Some(archive) = &self.saved_requests
                && archive.read(cx).list() != RequestList::Search
            {
                let entries = self.saved_entries(archive.read(cx).list(), cx);
                archive.update(cx, |archive, cx| archive.reload(entries, cx));
            }
            if let Some(view) = self.tags_view.clone() {
                let filter = view.read(cx).filter_tag().map(ToOwned::to_owned);
                let groups = self.load_and_prune_tag_groups(filter.as_deref(), cx);
                view.update(cx, |view, cx| view.reload(groups, cx));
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

    pub(super) fn sync_shared_storage(&mut self, cx: &mut Context<Self>) {
        let mut tabs_changed = false;
        if let Some(live_archive_ids) = self.live_archive_ids() {
            for tab in &mut self.tabs {
                if tab
                    .archive_id
                    .as_deref()
                    .is_some_and(|id| !live_archive_ids.contains(id))
                {
                    tab.archive_id = None;
                    tabs_changed = true;
                }
            }
        }
        if let Some(archive) = self.saved_requests.clone()
            && archive.read(cx).list() != RequestList::Search
        {
            let entries = self.saved_entries(archive.read(cx).list(), cx);
            if let Ok(ref loaded) = entries {
                self.remember_entry_tags(loaded, cx);
            }
            archive.update(cx, |archive, cx| archive.reload(entries, cx));
        }
        if let Some(view) = self.tags_view.clone() {
            let filter = view.read(cx).filter_tag().map(ToOwned::to_owned);
            let groups = self.load_and_prune_tag_groups(filter.as_deref(), cx);
            view.update(cx, |view, cx| view.reload(groups, cx));
        }
        if tabs_changed {
            cx.notify();
        }
    }

    fn empty_placeholder(&self, cx: &Context<Self>) -> impl IntoElement {
        let (background, icon_color) = {
            let palette = palette::get(cx);
            (palette.background, palette.icon)
        };
        div()
            .id("http-client-empty-placeholder")
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .bg(background)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .font_family("Asap Sharp")
                            .italic()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_size(rems(2.25))
                            .line_height(rems(2.5))
                            .text_color(icon_color)
                            .child("HTTP Client"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(icon_color.opacity(0.75))
                            .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                    ),
            )
            .child(
                div()
                    .id("empty-new-request-tab-cursor")
                    .cursor_pointer()
                    .child(
                        action_button("empty-new-request-tab", cx)
                            .size_12()
                            .p_0()
                            .child(
                                Icon::default()
                                    .data(OPEN_NEW_TAB_ICON)
                                    .with_size(Size::Size(px(32.0)))
                                    .text_color(icon_color),
                            )
                            .tooltip("New request tab")
                            .accessibility_label("New request tab")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_tab(window, cx)),
                            ),
                    )
                    .track_unfocused_cursor(),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (chrome, border, text_color, icon_color) = {
            let palette = palette::get(cx);
            (
                palette.toolbar,
                palette.separator,
                palette.foreground,
                palette.icon,
            )
        };
        let active_client = self.active_client();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family(cx.theme().font_family.clone())
            .text_color(text_color)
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
                            .icon(Icon::default().data(ARCHIVE_ICON))
                            .tooltip("Archived requests")
                            .accessibility_label("Archived requests")
                            .on_click(cx.listener(|this, _, window, cx| this.open_saved_requests(RequestList::Archive, window, cx))),
                    )
                    .content(
                        action_button("http-client-tags", cx)
                            .with_size(Size::Small)
                            .icon(Icon::default().data(include_bytes!("../../../assets/icons/hashtag.svg")))
                            .tooltip("Tags")
                            .accessibility_label("Tags")
                            .on_click(cx.listener(|this, _, window, cx| this.open_tags_view(None, window, cx))),
                    )
                    .content(self.import_curl_button(cx))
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
                    .content({
                        let workspace = cx.weak_entity();
                        action_button("http-client-overflow", cx)
                            .with_size(Size::Small)
                            .icon(Icon::default().data(MORE_VERTICAL_ICON))
                            .tooltip("More actions")
                            .accessibility_label("More actions")
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                                let export_workspace = workspace.clone();
                                let import_workspace = workspace.clone();
                                let about_workspace = workspace.clone();
                                menu.with_size(Size::Small)
                                    .min_w(window.rem_size() * 9.)
                                    .item_colors(
                                        cx.theme().popover_foreground,
                                        cx.theme().selection,
                                    )
                                    .item(
                                        info_menu_item(
                                            include_bytes!("../../../assets/icons/download.svg"),
                                            "Export…",
                                        )
                                        .on_click(move |_, window, cx| {
                                            let _ = export_workspace.update(cx, |_, cx| {
                                                // Open after menu dismissal restores focus to its trigger.
                                                cx.on_next_frame(
                                                    window,
                                                    move |workspace, window, cx| {
                                                        workspace.open_export_dialog(window, cx);
                                                    },
                                                );
                                            });
                                        }),
                                    )
                                    .item(
                                        info_menu_item(
                                            include_bytes!("../../../assets/icons/import.svg"),
                                            "Import…",
                                        )
                                        .on_click(move |_, _, cx| {
                                            // Keep file-picker activation synchronous inside the user gesture.
                                            let _ = import_workspace.update(cx, |workspace, _| {
                                                workspace.request_import_file();
                                            });
                                        }),
                                    )
                                    .separator()
                                    .item(
                                        info_menu_item(
                                            include_bytes!("../../../assets/icons/help.svg"),
                                            "About",
                                        )
                                        .on_click(move |_, window, cx| {
                                            let _ = about_workspace.update(cx, |_, cx| {
                                                // Open after menu dismissal restores focus to its trigger.
                                                cx.on_next_frame(
                                                    window,
                                                    move |workspace, window, cx| {
                                                        workspace.open_info_dialog(
                                                            InfoDialogPage::About,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                );
                                            });
                                        }),
                                    )
                            })
                    }),
            )
            .when(active_client.is_some(), |this| {
                let radius = cx.theme().radius;
                let foreground = workspace_tab_foreground();
                let tab_style = ButtonCustomVariant::new(cx).foreground(foreground);
                let url_font = cx.theme().mono_font_family.clone();
                let tab_slots = self.tab_slots(window);
                this.child(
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
                                        .data(OPEN_NEW_TAB_ICON)
                                        .text_color(icon_color),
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
                                    let selected = self.active_tab == Some(id);
                                    let client = tab.client.read(cx);
                                    let background = client.tab_color.background();
                                    let url = client.url.read(cx).value();
                                    let name = tab.display_name(cx);
                                    let owner = cx.weak_entity();
                                    let tab_menu = move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
                                        Self::tab_menu(&owner, id, menu, cx)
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
            })
            .map(|this| {
                if let Some(client) = active_client {
                    this.child(client)
                } else {
                    this.child(self.empty_placeholder(cx))
                }
            })
            .children(self.settings_dialog.clone())
            .children(self.saved_requests.clone())
            .children(self.archive_confirm.clone())
            .children(self.tags_view.clone())
            .children(self.info_dialog.clone())
            .when_some(self.transfer_dialog.as_ref(), |this, dialog| match dialog {
                TransferDialog::Export(dialog) => this.child(dialog.clone()),
                TransferDialog::Import(dialog) => this.child(dialog.clone()),
            })
            .children(self.transfer_busy_overlay.clone())
    }
}

fn info_menu_item(icon: &'static [u8], label: &'static str) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .child(Icon::default().data(icon).size_4())
            .child(label)
    })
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

fn detail_pane(content: impl IntoElement) -> AnyElement {
    div()
        .size_full()
        .max_w(rems(DETAIL_PANE_MAX_WIDTH_REMS))
        .mx_auto()
        .child(content)
        .into_any_element()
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

fn timeline_row(
    label: Div,
    time: impl IntoElement,
    cumulative: impl IntoElement,
) -> gpui_kit::base::UnfocusedCursorElement<Div> {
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
        .track_unfocused_cursor()
}
