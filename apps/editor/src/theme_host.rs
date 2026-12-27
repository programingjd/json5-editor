//! Connects the Theme dialog to the page, which keeps the choices and searches
//! for more themes: `editor/src/theme-controls.js`. The application supplies
//! `update_app` and `set_theme`.

use gpui_kit::{App, Global};
use wasm_bindgen::prelude::*;

use crate::{theme_import, theme_picker};

#[wasm_bindgen(inline_js = r#"
function dispatch(name, detail) {
  window.dispatchEvent(new CustomEvent(name, { detail }));
}

export function request_toggle_color_scheme() {
  // Let the Rust click handler unwind before CSS changes are reported to GPUI.
  queueMicrotask(() => dispatch('gpui-json5-toggle-color-scheme'));
}

export function request_select_theme(dark, id, background, foreground) {
  queueMicrotask(() => dispatch('gpui-json5-select-theme', { dark, id, background, foreground }));
}

export function request_theme_search(query, offset) {
  dispatch('gpui-json5-search-themes', { query, offset });
}

export function store_custom_themes(json) {
  dispatch('gpui-json5-store-custom-themes', json);
}

export function open_theme_picker() {
  dispatch('gpui-json5-import-theme');
}
"#)]
extern "C" {
    pub(super) fn request_toggle_color_scheme();
    pub(super) fn request_select_theme(dark: bool, id: &str, background: &str, foreground: &str);
    pub(super) fn request_theme_search(query: &str, offset: u32);
    pub(super) fn store_custom_themes(json: &str);
    pub(super) fn open_theme_picker();
}

#[derive(PartialEq)]
pub(super) struct ColorScheme {
    pub(super) dark: bool,
    pub(super) overridden: bool,
    /// Chosen themes by mode; an empty id is the default one.
    pub(super) dark_theme: String,
    pub(super) light_theme: String,
}
impl Global for ColorScheme {}

impl ColorScheme {
    pub(super) fn theme(&self, dark: bool) -> &str {
        if dark {
            &self.dark_theme
        } else {
            &self.light_theme
        }
    }
}

pub(super) fn init(scheme: ColorScheme, custom_themes: &str, cx: &mut App) {
    cx.set_global(scheme);
    cx.set_global(theme_picker::CustomThemes::load(custom_themes));
    cx.set_global(theme_picker::FoundThemes::default());
    crate::set_theme(cx);
}

/// The launch can finish after the page has started to report changes.
fn update_themes(update: impl FnOnce(&mut App)) {
    crate::update_app(|cx| {
        if cx.has_global::<ColorScheme>() {
            update(cx);
        }
    });
}

// CSS is the source of truth; this only updates GPUI's render snapshot.
#[wasm_bindgen]
pub fn set_color_scheme(dark: bool, overridden: bool, dark_theme: String, light_theme: String) {
    let scheme = ColorScheme {
        dark,
        overridden,
        dark_theme,
        light_theme,
    };
    update_themes(|cx| {
        let current = cx.global::<ColorScheme>();
        if *current == scheme {
            return;
        }
        let palette_changed = current.dark != dark || current.theme(dark) != scheme.theme(dark);
        cx.set_global(scheme);
        if palette_changed {
            crate::set_theme(cx);
        }
        cx.refresh_windows();
    });
}

/// Adds the themes of a file. `first` is false for the other files of the same
/// import.
#[wasm_bindgen]
pub fn import_theme(file_name: &str, contents: &[u8], first: bool) {
    update_themes(|cx| theme_picker::import(file_name, contents, first, cx));
}

/// Shows the themes of an extension which matches the query, from these files.
#[wasm_bindgen]
pub fn add_found_themes(query: &str, extension: &str, paths: Vec<String>, contents: Vec<String>) {
    let files = std::iter::zip(paths, contents).collect();
    let themes = theme_import::import_extension(&files);
    update_themes(|cx| theme_picker::add_found(query, extension, themes, cx));
}

/// Shows the themes of an extension which matches the query, from its archive.
#[wasm_bindgen]
pub fn add_found_archive(query: &str, extension: &str, archive: &[u8]) {
    let themes = theme_import::import(extension, archive).unwrap_or_default();
    update_themes(|cx| theme_picker::add_found(query, extension, themes, cx));
}

/// Ends a search for themes. `next` is where to look for more, unless it is 0.
#[wasm_bindgen]
pub fn finish_theme_search(query: &str, next: u32, failed: bool) {
    update_themes(|cx| theme_picker::finish_search(query, next, failed, cx));
}

/// Follows the custom themes which another page saved.
#[wasm_bindgen]
pub fn set_custom_themes(json: &str) {
    update_themes(|cx| theme_picker::reload(json, cx));
}
