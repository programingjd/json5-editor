//! HTTP client application.

use std::{cell::RefCell, sync::Arc};

use gpui_kit::component::theme::Theme;
use gpui_kit::{
    App, AppContext as _, ApplicationHandle, Entity, Global, Hsla, Rgba, WindowOptions, rgb,
};
use js_sys::Function;
use wasm_bindgen::prelude::*;

mod archive;
mod body_toolbar;
mod buttons;
mod client;
mod curl;
mod curl_import;
#[path = "../../editor/src/cursor_preservation.rs"]
mod cursor_preservation;
mod header_picker;
mod info_dialogs;
#[path = "../../editor/src/json5_format.rs"]
mod json5_format;
#[path = "../../editor/src/palette.rs"]
mod palette;
#[path = "../../editor/src/paste_format.rs"]
mod paste_format;
mod query;
mod request_date;
mod request_defaults;
mod request_fields;
mod request_search;
mod request_tags;
mod response_cookies;
mod response_headers;
#[path = "../../editor/src/search_panel.rs"]
mod search_panel;
mod tags_view;
#[path = "../../editor/src/theme_host.rs"]
mod theme_host;
#[path = "../../editor/src/theme_import.rs"]
mod theme_import;
#[path = "../../editor/src/theme_picker.rs"]
mod theme_picker;
#[path = "../../editor/src/themes.rs"]
mod themes;
mod transfer_dialogs;
use body_toolbar::{
    bordered_action_button, editor_separator_color, search_tooltip, toolbar_button_style,
};
#[path = "../../editor/src/syntax_data.rs"]
mod syntax_data;
#[path = "../../editor/src/tree_sitter_highlighter.rs"]
mod tree_sitter_highlighter;
#[path = "../../editor/src/web_support.rs"]
mod web_support;
mod workspace_tabs;

use client::{ClientCallbacks, HttpClient, Workspace};
use request_defaults::RequestDefaults;
use theme_host::ColorScheme;

thread_local! {
    static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

struct ClientView(Entity<Workspace>);
impl Global for ClientView {}

#[wasm_bindgen]
pub fn run(
    dark: bool,
    overridden: bool,
    dark_theme: String,
    light_theme: String,
    custom_themes: String,
    inter: Vec<u8>,
    mono: Vec<u8>,
    inter_italic: Vec<u8>,
    asap_sharp: Vec<u8>,
    send: Function,
    queue_edit: Function,
    load_request: Function,
    pick_binary: Function,
    clear_binary: Function,
    download_response: Function,
    body_action: Function,
    close_tab: Function,
    archive_tab: Function,
    duplicate_tab: Function,
    import_curl: Function,
    ready: Function,
    preview: String,
    request_defaults: String,
    persist_request_defaults: Function,
    list_saved_requests: Function,
    restore_saved_request: Function,
    delete_saved_request: Function,
    preview_saved_request: Function,
    request_tags: String,
    persist_request_tags: Function,
    export_requests: Function,
    pick_import_file: Function,
    apply_import: Function,
    sbom_url: String,
    notice_url: String,
) -> Result<(), JsValue> {
    console_error_panic_hook::set_once();
    let fonts = vec![
        web_support::decode_font("Inter", &inter)?,
        web_support::decode_font("Inter Italic", &inter_italic)?,
        web_support::decode_font("CommitMono", &mono)?,
        web_support::decode_font("Asap Sharp", &asap_sharp)?,
    ];
    let preview = if preview.is_empty() {
        None
    } else {
        serde_json::from_str(&preview).map_err(|error| JsValue::from_str(&error.to_string()))?
    };
    gpui_kit::web::init_logging();
    let app = web_support::web_application().run_embedded(move |cx| {
        gpui_kit::init(cx);
        client::bind_keys(cx);
        response_cookies::bind_keys(cx);
        response_headers::bind_keys(cx);
        cx.text_system()
            .add_fonts(fonts)
            .expect("Register HTTP client fonts");
        let scheme = ColorScheme {
            dark,
            overridden,
            dark_theme,
            light_theme,
        };
        theme_host::init(scheme, &custom_themes, cx);
        let defaults = RequestDefaults::from_storage(&request_defaults);
        let history = serde_json::to_string(&defaults.history).expect("Serialize history settings");
        let window = gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            let callbacks = ClientCallbacks {
                send,
                queue_edit,
                load_request,
                pick_binary,
                clear_binary,
                download_response,
                body_action,
                close_tab,
                archive_tab,
                duplicate_tab,
                import_curl,
                list_saved_requests,
                restore_saved_request,
                delete_saved_request,
                preview_saved_request,
                export_requests,
                pick_import_file,
                apply_import,
            };
            cx.new(|cx| {
                Workspace::new(
                    window,
                    cx,
                    callbacks,
                    preview,
                    defaults,
                    persist_request_defaults,
                    request_tags,
                    persist_request_tags,
                    sbom_url.into(),
                    notice_url.into(),
                )
            })
        });
        cx.activate(true);
        // The window opens asynchronously; JS waits for `ready` before it
        // calls back into the workspace.
        cx.spawn(async move |cx| {
            let (_, view) = window.await.expect("Open HTTP client window");
            cx.update(|cx| cx.set_global(ClientView(view)));
            let _ = ready.call1(&JsValue::UNDEFINED, &JsValue::from_str(&history));
        })
        .detach();
    });
    APPLICATION.with(|application| *application.borrow_mut() = Some(app));
    Ok(())
}

const WORKSPACE_TAB_FOREGROUND: u32 = 0x2b2b2b;
const DETAIL_PANE_MAX_WIDTH_REMS: f32 = 58.5;
const TIMELINE_REQUEST_FOREGROUND: u32 = 0xfd86ff;
const TIMELINE_RESPONSE_FOREGROUND: u32 = 0x9d65ff;

fn timeline_foregrounds() -> (Hsla, Hsla) {
    (
        rgb(TIMELINE_REQUEST_FOREGROUND).into(),
        rgb(TIMELINE_RESPONSE_FOREGROUND).into(),
    )
}

fn workspace_tab_foreground() -> Hsla {
    rgb(WORKSPACE_TAB_FOREGROUND).into()
}

fn to_rgb(color: Hsla) -> themes::Rgb {
    u32::from(Rgba::from(color)) >> 8
}

fn set_theme(cx: &mut App) {
    let scheme = cx.global::<ColorScheme>();
    let dark = scheme.dark;
    let mut palette = theme_picker::palette(scheme.theme(dark), dark, cx);
    // Responses have the background of the toolbar, where the selection of a theme
    // can be invisible.
    if let Some(accent) = palette.accent
        && themes::contrast(to_rgb(palette.selection), to_rgb(palette.toolbar)) < 1.12
    {
        palette.selection = accent;
    }
    let palette = palette::apply(palette, cx);
    Theme::update(cx, |theme| {
        theme.colors.table = palette.toolbar;
        theme.colors.table_head = palette.toolbar;
        theme.colors.table_head_foreground = palette.icon;
        theme.colors.table_hover = palette.hover;
        theme.colors.table_row_border = palette.border.opacity(0.5);
        if let Some(accent) = palette.accent {
            theme.colors.tab_active = accent;
            theme.colors.tab_active_foreground = palette.foreground;
            return;
        }
        theme.colors.tab_active = rgb(0x553d66).into();
        theme.colors.tab_active_foreground = rgb(0xa9b7c6).into();
        if dark {
            let current_line = Hsla::from(rgb(0x524b5a)).opacity(0.5);
            Arc::make_mut(&mut theme.highlight_theme)
                .style
                .editor_active_line = Some(current_line);
        }
    });
    if let Some(view) = cx.try_global::<ClientView>().map(|view| view.0.clone()) {
        view.update(cx, |view, cx| view.update_search_colors(cx));
    }
}

fn update_app(update: impl FnOnce(&mut App)) {
    APPLICATION.with(|application| {
        if let Some(handle) = application.borrow().as_ref() {
            handle.update(update);
        }
    });
}

fn update_view<T>(
    tab_id: u32,
    update: impl FnOnce(&mut HttpClient, &mut gpui_kit::Context<HttpClient>) -> T,
) -> Option<T> {
    let mut value = None;
    update_app(|cx| {
        if let Some(view) = client_tab(tab_id, cx) {
            value = Some(view.update(cx, update));
        }
    });
    value
}

fn update_workspace_in_window<T>(
    update: impl FnOnce(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>) -> T,
) -> Option<T> {
    let mut value = None;
    update_app(|cx| {
        let Some(view) = cx.try_global::<ClientView>().map(|view| view.0.clone()) else {
            return;
        };
        let Some(window) = cx.windows().into_iter().next() else {
            return;
        };
        let _ = cx.update_window(window, |_, window, cx| {
            value = Some(view.update(cx, |view, cx| update(view, window, cx)));
        });
    });
    value
}

#[wasm_bindgen]
pub fn save_open_tabs() -> String {
    let mut saved = String::new();
    update_app(|cx| {
        if let Some(view) = cx.try_global::<ClientView>() {
            saved = serde_json::to_string(&view.0.read(cx).save_open_tabs(cx))
                .expect("Serialize open request tabs");
        }
    });
    saved
}

#[wasm_bindgen]
pub fn restore_open_tabs(saved: &str) -> bool {
    let Ok(saved) = serde_json::from_str(saved) else {
        return false;
    };
    update_workspace_in_window(|view, window, cx| view.restore_open_tabs(saved, window, cx))
        .unwrap_or(false)
}

#[wasm_bindgen]
pub fn handle_editor_shortcut(key: &str, shift: bool, repeat: bool) -> bool {
    update_workspace_in_window(|view, window, cx| {
        view.handle_editor_shortcut(key, shift, repeat, window, cx)
    })
    .unwrap_or(false)
}

fn update_view_in_window<T>(
    tab_id: u32,
    update: impl FnOnce(&mut HttpClient, &mut gpui_kit::Window, &mut gpui_kit::Context<HttpClient>) -> T,
) -> Option<T> {
    let mut value = None;
    update_app(|cx| {
        let (Some(view), Some(window)) = (client_tab(tab_id, cx), cx.windows().into_iter().next())
        else {
            return;
        };
        let _ = cx.update_window(window, |_, window, cx| {
            value = Some(view.update(cx, |view, cx| update(view, window, cx)));
        });
    });
    value
}

fn client_tab(tab_id: u32, cx: &App) -> Option<Entity<HttpClient>> {
    cx.try_global::<ClientView>()?.0.read(cx).tab(tab_id)
}

#[wasm_bindgen]
pub fn consume_custom_context_menu() -> bool {
    APPLICATION.with(|application| {
        application
            .borrow()
            .as_ref()
            .is_some_and(web_support::consume_custom_context_menu)
    })
}

#[wasm_bindgen]
pub fn finish_archive(tab_id: u32, error: String, archive_id: String) {
    update_workspace_in_window(|view, _, cx| view.finish_archive(tab_id, error, archive_id, cx));
}

#[wasm_bindgen]
pub fn open_archived_request(
    archive_id: String,
    request: String,
    text: String,
) -> Result<u32, JsValue> {
    let request = serde_json::from_str(&request)
        .map_err(|error| JsValue::from_str(&format!("The archived request is invalid: {error}")))?;
    update_workspace_in_window(|view, window, cx| {
        view.open_archived_request(archive_id, request, text, window, cx)
    })
    .ok_or_else(|| JsValue::from_str("The HTTP client is unavailable."))?
    .map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn open_history_request(saved: &str) -> Result<u32, JsValue> {
    let saved = serde_json::from_str(saved)
        .map_err(|error| JsValue::from_str(&format!("The history entry is invalid: {error}")))?;
    update_workspace_in_window(|view, window, cx| view.open_history_request(saved, window, cx))
        .ok_or_else(|| JsValue::from_str("The HTTP client is unavailable."))?
        .map_err(|error| JsValue::from_str(&error))
}

#[wasm_bindgen]
pub fn finish_saved_request_restore(error: String) {
    update_workspace_in_window(|view, window, cx| {
        view.finish_saved_request_restore(error, window, cx)
    });
}

#[wasm_bindgen]
pub fn finish_saved_request_delete(error: String) {
    update_workspace_in_window(|view, window, cx| {
        view.finish_saved_request_delete(error, window, cx)
    });
}

#[wasm_bindgen]
pub fn sync_shared_storage() {
    update_workspace_in_window(|view, _, cx| view.sync_shared_storage(cx));
}

#[wasm_bindgen]
pub fn set_tab_uuid(tab_id: u32, uuid: String) {
    update_workspace_in_window(|view, _, cx| view.set_tab_uuid(tab_id, uuid, cx));
}

#[wasm_bindgen]
pub fn finish_export(error: String) {
    update_workspace_in_window(|view, window, cx| view.finish_export(error, window, cx));
}

#[wasm_bindgen]
pub fn open_import_dialog(summary: &str) {
    let summary =
        serde_json::from_str(summary).unwrap_or_else(|error| transfer_dialogs::ImportSummary {
            file_name: "Selected file".into(),
            error: Some(format!("Could not read import summary: {error}").into()),
            ..Default::default()
        });
    update_workspace_in_window(|view, window, cx| view.open_import_dialog(summary, window, cx));
}

#[wasm_bindgen]
pub fn finish_import(result: &str) {
    let result =
        serde_json::from_str(result).unwrap_or_else(|error| transfer_dialogs::ImportResult {
            error: Some(format!("Could not read import result: {error}").into()),
            ..Default::default()
        });
    update_workspace_in_window(|view, window, cx| view.finish_import(result, window, cx));
}

#[wasm_bindgen]
pub fn set_transfer_busy(activity: &str) {
    let activity = transfer_dialogs::TransferActivity::from_wire(activity);
    update_workspace_in_window(|view, window, cx| view.set_transfer_busy(activity, window, cx));
}

#[wasm_bindgen]
pub fn selected_response_text() -> String {
    update_workspace_in_window(|view, window, cx| view.selected_response_text(window, cx))
        .unwrap_or_default()
}

#[wasm_bindgen]
pub fn binary_drop_tab(x: f32, y: f32) -> i32 {
    let mut tab = -1;
    let position = gpui_kit::point(gpui_kit::px(x), gpui_kit::px(y));
    update_app(|cx| {
        if let Some(view) = cx.try_global::<ClientView>()
            && let Some(id) = view.0.read(cx).binary_drop_tab(position, cx)
        {
            tab = id as i32;
        }
    });
    tab
}

#[wasm_bindgen]
pub fn binary_paste_tab() -> i32 {
    update_workspace_in_window(|view, window, cx| view.binary_paste_tab(window, cx))
        .flatten()
        .map_or(-1, |id| id as i32)
}

#[wasm_bindgen]
pub fn paste_request_cookies(text: &str) -> bool {
    update_workspace_in_window(|view, window, cx| view.paste_request_cookies(text, window, cx))
        .unwrap_or(false)
}

/// Reports whether clipboard text is a cURL command without touching the workspace.
#[wasm_bindgen]
pub fn looks_like_curl(text: &str) -> bool {
    curl_import::looks_like_curl(text)
}

#[wasm_bindgen]
pub fn set_clipboard_curl(available: bool) {
    update_workspace_in_window(|view, window, cx| {
        if view.set_clipboard_curl(available, cx) {
            window.refresh();
        }
    });
}

/// Opens the cURL command in `text` as a new request tab. Returns the tab or -1.
#[wasm_bindgen]
pub fn import_curl(text: &str) -> i32 {
    update_workspace_in_window(|view, window, cx| view.import_curl(text, window, cx))
        .and_then(Result::ok)
        .map_or(-1, |id| id as i32)
}

#[wasm_bindgen]
pub fn set_binary_drag_over(tab_id: i32) {
    let target = u32::try_from(tab_id).ok();
    update_app(|cx| {
        if let Some(view) = cx.try_global::<ClientView>().map(|view| view.0.clone()) {
            view.update(cx, |view, cx| view.set_binary_drag_over(target, cx));
        }
    });
}

#[wasm_bindgen]
pub fn begin_response(tab_id: u32) {
    update_view(tab_id, HttpClient::begin_response);
}

#[wasm_bindgen]
pub fn mark_request_run(tab_id: u32) {
    update_view(tab_id, |view, _| view.mark_request_run());
}

#[wasm_bindgen]
pub fn finish_request_search(id: u32, entries: &str, error: String) {
    update_workspace_in_window(|view, _, cx| view.finish_request_search(id, entries, error, cx));
}

#[wasm_bindgen]
pub fn finish_request_error(tab_id: u32, error: String, timeline: String) {
    let timeline = serde_json::from_str(&timeline).unwrap_or_default();
    update_view_in_window(tab_id, |view, window, cx| {
        view.finish_request_error(error, timeline, window, cx)
    });
}

#[wasm_bindgen]
pub fn install_non_json_response(tab_id: u32, metadata: String, body: String) -> bool {
    update_view_in_window(tab_id, |view, window, cx| {
        view.install_non_json_response(&metadata, body, window, cx)
    })
    .unwrap_or(false)
}

#[wasm_bindgen]
pub fn set_request_loading(tab_id: u32, loading: bool) {
    update_view(tab_id, |view, cx| view.set_request_loading(loading, cx));
}

#[wasm_bindgen]
pub fn set_binary_file(tab_id: u32, name: String, size: f64) {
    update_view(tab_id, |view, cx| {
        view.set_binary_file(name, size.max(0.0) as u64, cx)
    });
}

#[wasm_bindgen]
pub fn prepare_body(tab_id: u32, response: bool, id: u32, contents: String) -> bool {
    update_view(tab_id, |view, cx| {
        view.prepare_body(response, id, contents, cx)
    })
    .is_some()
}

#[wasm_bindgen]
pub fn prepare_body_bytes(tab_id: u32, response: bool, id: u32, contents: Vec<u8>) -> bool {
    let contents = match String::from_utf8(contents) {
        Ok(s) => s,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };
    update_view(tab_id, |view, cx| {
        view.prepare_body(response, id, contents, cx)
    })
    .is_some()
}

#[wasm_bindgen]
pub fn advance_body_preparation(tab_id: u32, response: bool, id: u32) -> i32 {
    update_view(tab_id, |view, cx| {
        view.advance_body_preparation(response, id, cx)
    })
    .unwrap_or(-1)
}

#[wasm_bindgen]
pub fn body_preparation_progress(tab_id: u32, response: bool, id: u32) -> Vec<u32> {
    update_view(tab_id, |view, _| {
        view.body_preparation_progress(response, id)
    })
    .unwrap_or_default()
}

#[wasm_bindgen]
pub fn cancel_body_preparation(tab_id: u32, response: bool, id: u32) {
    update_view(tab_id, |view, _| view.cancel_body_preparation(response, id));
}

#[wasm_bindgen]
pub fn install_body(
    tab_id: u32,
    response: bool,
    metadata: String,
    highlights: Vec<u32>,
    folds: Vec<u32>,
    brackets: Vec<u32>,
    diagnostics: String,
) -> bool {
    update_view_in_window(tab_id, |view, window, cx| {
        view.install_body(
            response,
            &metadata,
            highlights,
            &folds,
            brackets,
            &diagnostics,
            window,
            cx,
        )
    })
    .unwrap_or(false)
}

#[wasm_bindgen]
pub fn apply_syntax(
    tab_id: u32,
    revision: u32,
    highlights: Vec<u32>,
    folds: Vec<u32>,
    brackets: Vec<u32>,
    diagnostics: String,
) {
    update_view(tab_id, |view, cx| {
        view.apply_syntax(revision, highlights, &folds, brackets, &diagnostics, cx);
    });
}

#[wasm_bindgen]
pub fn take_pending_body_action(tab_id: u32) -> JsValue {
    update_view(tab_id, |view, _| view.take_pending_body_action()).unwrap_or(JsValue::NULL)
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn finish_prepared_body_action(
    tab_id: u32,
    revision: u32,
    changed: bool,
    cancelled: bool,
    prepared_id: u32,
    has_selection: bool,
    selection_start: usize,
    selection_end: usize,
    error: String,
) {
    update_view_in_window(tab_id, |view, window, cx| {
        view.finish_prepared_body_action(
            revision,
            changed,
            cancelled,
            prepared_id,
            has_selection,
            selection_start,
            selection_end,
            error,
            window,
            cx,
        );
    });
}

#[wasm_bindgen]
pub fn finish_body_action(
    tab_id: u32,
    response: bool,
    action: String,
    revision: u32,
    content: String,
    error: String,
) {
    update_view_in_window(tab_id, |view, window, cx| {
        view.finish_body_action(response, &action, revision, content, error, window, cx);
    });
}
