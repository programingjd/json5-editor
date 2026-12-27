use gpui_kit::base::input::{HighlightStyleResolver, SharedHighlightStyleResolver};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::{App, Global, HighlightStyle, Hsla};
use std::sync::Arc;

#[derive(serde::Deserialize)]
pub(super) struct Palette {
    pub(super) background: Hsla,
    pub(super) foreground: Hsla,
    pub(super) toolbar: Hsla,
    pub(super) popover: Hsla,
    pub(super) ui_foreground: Hsla,
    pub(super) icon: Hsla,
    pub(super) hover: Hsla,
    pub(super) active: Hsla,
    pub(super) border: Hsla,
    pub(super) separator: Hsla,
    /// Above the status bar, when not the default color of the mode.
    #[serde(default)]
    pub(super) status_border: Option<Hsla>,
    #[serde(default)]
    pub(super) scrollbar: Option<Hsla>,
    pub(super) selection: Hsla,
    pub(super) caret: Hsla,
    pub(super) link: Hsla,
    /// Behind the selected tabs of the HTTP client, when not in its own color.
    #[serde(default)]
    #[allow(dead_code)]
    pub(super) accent: Option<Hsla>,
    /// Error messages, when not in the default red of the mode.
    #[serde(default)]
    pub(super) error: Option<Hsla>,
    pub(super) error_marker: Hsla,
    pub(super) search: Hsla,
    pub(super) bracket_foreground: Hsla,
    pub(super) bracket_background: Hsla,
    pub(super) fold_foreground: Hsla,
    pub(super) fold_background: Hsla,
    pub(super) syntax: HighlightTheme,
}
struct ActivePalette(Arc<Palette>);
impl Global for ActivePalette {}

/// The default themes: Darcula and JetBrains Default.
pub(super) fn built_in(dark: bool) -> Palette {
    serde_json::from_str(if dark {
        include_str!("dark-theme.json")
    } else {
        include_str!("light-theme.json")
    })
    .expect("valid bundled editor palette")
}
pub(super) fn get(cx: &App) -> &Palette {
    &cx.global::<ActivePalette>().0
}
pub(super) fn styles(cx: &App) -> SharedHighlightStyleResolver {
    cx.global::<ActivePalette>().0.clone()
}

impl HighlightStyleResolver for Palette {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        match name {
            "folded" => Some(HighlightStyle {
                color: Some(self.fold_foreground),
                ..Default::default()
            }),
            "folded.background" => Some(HighlightStyle {
                color: Some(self.fold_background),
                ..Default::default()
            }),
            _ => self.syntax.style.syntax.style(name),
        }
    }
}

pub(super) fn apply(palette: Palette, cx: &mut App) -> Arc<Palette> {
    use gpui_kit::component::theme::Theme;

    Theme::update(cx, |theme| {
        theme.font_family = "Inter".into();
        theme.mono_font_family = "CommitMono".into();
    });
    // A dark theme can be used for light mode.
    Theme::change(palette.syntax.appearance, None, cx);
    let palette = Arc::new(palette);
    cx.set_global(ActivePalette(palette.clone()));
    Theme::update(cx, |theme| {
        theme.colors.background = palette.background;
        theme.colors.foreground = palette.foreground;
        theme.colors.muted = palette.toolbar;
        theme.colors.muted_foreground = palette.icon;
        theme.colors.popover = palette.popover;
        theme.colors.popover_foreground = palette.ui_foreground;
        theme.colors.link = palette.link;
        theme.colors.border = palette.border;
        theme.colors.selection = palette.selection;
        theme.colors.caret = palette.caret;
        theme.colors.input = palette.background;
        if let Some(border) = palette.status_border {
            theme.colors.status_bar_border = border;
        }
        if let Some(scrollbar) = palette.scrollbar {
            theme.colors.scrollbar_thumb = scrollbar.opacity(0.9);
            theme.colors.scrollbar_thumb_hover = scrollbar;
        }
        if let Some(error) = palette.error {
            theme.colors.red = error;
            theme.colors.danger = error;
        }
        theme.highlight_theme = std::sync::Arc::new(palette.syntax.clone());
    });
    palette
}
