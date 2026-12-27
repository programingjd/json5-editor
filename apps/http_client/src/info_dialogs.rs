use std::sync::Arc;

use gpui_kit::base::{FocusTrapElement as _, UnfocusedCursorExt as _};
use gpui_kit::component::{
    ActiveTheme as _, Colorize as _, Icon, Sizable as _, Size,
    button::{Button, ButtonRounded, ButtonVariants as _},
    kbd::ShortcutHint,
    link::Link,
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Context, Div, ElementId, Entity, FocusHandle,
    Focusable, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    WeakEntity, Window, div, prelude::FluentBuilder as _, px, rems,
};

use crate::{
    body_toolbar::toolbar_button_style,
    client::Workspace,
    theme_picker::{self, ThemePicker},
};

const REPOSITORY: &str = "https://github.com/programingjd/json5-editor";

pub(super) const OPEN: &str = "Ctrl/Cmd+O";
pub(super) const SAVE: &str = "Ctrl/Cmd+S";
pub(super) const REPAIR: &str = "Ctrl/Cmd+B";
pub(super) const INDENT: &str = "Ctrl/Cmd+I";
pub(super) const CONVERT: &str = "Ctrl/Cmd+J";
pub(super) const COLLAPSE_ALL: &str = "Ctrl/Cmd+Shift+-";
pub(super) const EXPAND_ALL: &str = "Ctrl/Cmd+Shift++ or Ctrl/Cmd+Shift+=";
pub(super) const COLLAPSE_CHILDREN: &str = "Ctrl/Cmd+-";
pub(super) const EXPAND_CHILDREN: &str = "Ctrl/Cmd++ or Ctrl/Cmd+=";

#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function is_mac_platform() {
    const platform = navigator.userAgentData?.platform || navigator.platform || navigator.userAgent || '';
    return /mac/i.test(platform);
}
"#)]
extern "C" {
    pub(super) fn is_mac_platform() -> bool;
}

fn display_keys(keys: &str, mac: bool) -> SharedString {
    let keys = keys.replace("Ctrl/Cmd", if mac { "Cmd" } else { "Ctrl" });
    if mac {
        keys.replace("Alt", "Option")
    } else {
        keys
    }
    .into()
}

fn key_hint(keys: &str) -> ShortcutHint {
    // Labels are authored here with complete alternatives. A final '+' is
    // the Plus key itself, rather than another separator.
    fn combination(label: &str) -> Vec<SharedString> {
        let mut keys: Vec<_> = label
            .split('+')
            .filter(|key| !key.is_empty())
            .map(SharedString::new)
            .collect();
        if label.ends_with('+') {
            keys.push("+".into());
        }
        keys
    }

    let mut alternatives = keys.split(" or ");
    let hint = ShortcutHint::new(combination(alternatives.next().unwrap_or_default()));
    alternatives.fold(hint, |hint, keys| hint.with_alternative(combination(keys)))
}

pub(super) fn shortcut_tooltip(
    label: &'static str,
    keys: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    let keys = display_keys(keys, is_mac_platform());
    Tooltip::element(move |_, _| {
        div().flex().items_center().gap_2().child(label).child(
            key_hint(&keys)
                .text_size(rems(0.53125))
                .font_weight(FontWeight::NORMAL),
        )
    })
    .build(window, cx)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InfoDialogPage {
    About,
    Shortcuts,
    Theme,
}

impl InfoDialogPage {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::About => "About",
            Self::Shortcuts => "Keyboard Shortcuts",
            Self::Theme => "Theme",
        }
    }
}

struct DependencyNotice {
    name: SharedString,
    attribution: SharedString,
    website: SharedString,
    license: SharedString,
    repository: SharedString,
    license_url: SharedString,
    source_focus: FocusHandle,
    website_focus: FocusHandle,
    license_focus: FocusHandle,
}

#[derive(serde::Deserialize)]
struct RawNotice {
    name: String,
    #[serde(default)]
    attribution: String,
    website: String,
    license: String,
    repository: String,
    license_url: String,
}

#[derive(serde::Deserialize)]
struct NoticeSections {
    color_schemes: Vec<RawNotice>,
    editor_themes: Vec<RawNotice>,
    icons: Vec<RawNotice>,
    fonts: Vec<RawNotice>,
    libraries: Vec<RawNotice>,
}

#[derive(Clone, Copy)]
struct Shortcut {
    label: &'static str,
    other: &'static str,
    mac: &'static str,
}

impl Shortcut {
    const fn new(label: &'static str, keys: &'static str) -> Self {
        Self {
            label,
            other: keys,
            mac: keys,
        }
    }

    const fn on_mac(mut self, keys: &'static str) -> Self {
        self.mac = keys;
        self
    }

    fn keys(&self, mac: bool) -> SharedString {
        display_keys(if mac { self.mac } else { self.other }, mac)
    }
}

const SHORTCUT_SECTIONS: &[(&str, &[u8], &[Shortcut])] = &[
    (
        "Files",
        include_bytes!("../../../assets/icons/file-set.svg"),
        &[
            Shortcut::new("Open file", OPEN),
            Shortcut::new("Download file", SAVE),
            Shortcut::new("Repair JSON", REPAIR),
            Shortcut::new("Indent document", INDENT),
            Shortcut::new("Convert to JSON", CONVERT),
        ],
    ),
    (
        "Editing",
        include_bytes!("../../../assets/icons/edit.svg"),
        &[
            Shortcut::new("Undo", "Ctrl/Cmd+Z"),
            Shortcut::new("Redo", "Ctrl/Cmd+Y or Ctrl/Cmd+Shift+Z"),
            Shortcut::new("Duplicate selection or line", "Ctrl/Cmd+D"),
            Shortcut::new("Indent selection", "Tab"),
            Shortcut::new("Unindent selection", "Shift+Tab"),
        ],
    ),
    (
        "Caret/Cursor",
        include_bytes!("../../../assets/icons/cursor-text.svg"),
        &[
            Shortcut::new("Add caret at pointer", "Alt+Click"),
            Shortcut::new("Add caret above / below", "Alt+Shift+↑ or Alt+Shift+↓")
                .on_mac("Option+Shift+↑ or Option+Shift+↓ or Cmd+Option+↑ or Cmd+Option+↓"),
            Shortcut::new("Rectangular selection", "Alt+Drag or Alt+Shift+Drag"),
            Shortcut::new("Keep only the active caret (search closed)", "Escape"),
        ],
    ),
    (
        "Find and replace",
        include_bytes!("../../../assets/icons/find.svg"),
        &[
            Shortcut::new("Open or focus Find", "Ctrl/Cmd+F"),
            Shortcut::new("Open Find and replace", "Ctrl/Cmd+R"),
            Shortcut::new("Next match", "F3"),
            Shortcut::new("Previous match", "Shift+F3"),
            Shortcut::new(
                "Replace current match (in Replace)",
                "Enter or Shift+Enter",
            ),
            Shortcut::new("Insert newline in Find or Replace", "Ctrl/Cmd+Shift+Enter"),
            Shortcut::new("Close search, including from the editor", "Escape"),
        ],
    ),
    (
        "Folding",
        include_bytes!("../../../assets/icons/collapse-all.svg"),
        &[
            Shortcut::new("Collapse all scopes", COLLAPSE_ALL),
            Shortcut::new("Expand all scopes", EXPAND_ALL),
            Shortcut::new("Collapse current scope", COLLAPSE_CHILDREN),
            Shortcut::new("Expand current scope", EXPAND_CHILDREN),
        ],
    ),
];

pub(super) struct InfoDialog {
    page: InfoDialogPage,
    theme_picker: Option<Entity<ThemePicker>>,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    repository_focus: FocusHandle,
    license_focus: FocusHandle,
    jetbrains_focus: FocusHandle,
    zed_focus: FocusHandle,
    bom_focus: FocusHandle,
    notice_focus: FocusHandle,
    jetbrains_logo: Arc<gpui_kit::Image>,
    sbom_url: SharedString,
    notice_url: SharedString,
    color_schemes: Vec<DependencyNotice>,
    icons: Vec<DependencyNotice>,
    fonts: Vec<DependencyNotice>,
    libraries: Vec<DependencyNotice>,
}

impl Focusable for InfoDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl InfoDialog {
    pub(super) fn new(
        page: InfoDialogPage,
        workspace: WeakEntity<Workspace>,
        sbom_url: SharedString,
        notice_url: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let notices: NoticeSections =
            serde_json::from_str(include_str!("../../../assets/dependency-notices.json"))
                .expect("Generated dependency notices must be valid JSON");
        cx.new(|cx| {
            let mut convert = |notice: RawNotice| DependencyNotice {
                name: notice.name.into(),
                attribution: notice.attribution.into(),
                website: notice.website.into(),
                license: if notice.license.is_empty() {
                    SharedString::default()
                } else {
                    format!("{} License", notice.license).into()
                },
                repository: notice.repository.into(),
                license_url: notice.license_url.into(),
                source_focus: cx.focus_handle().tab_stop(true),
                website_focus: cx.focus_handle().tab_stop(true),
                license_focus: cx.focus_handle().tab_stop(true),
            };
            let color_schemes = notices
                .color_schemes
                .into_iter()
                .chain(notices.editor_themes)
                .map(&mut convert)
                .collect();
            let icons = notices.icons.into_iter().map(&mut convert).collect();
            let fonts = notices.fonts.into_iter().map(&mut convert).collect();
            let libraries = notices.libraries.into_iter().map(&mut convert).collect();
            let mut this = Self {
                page,
                theme_picker: None,
                workspace,
                focus: cx.focus_handle(),
                repository_focus: cx.focus_handle().tab_stop(true),
                license_focus: cx.focus_handle().tab_stop(true),
                jetbrains_focus: cx.focus_handle().tab_stop(true),
                zed_focus: cx.focus_handle().tab_stop(true),
                bom_focus: cx.focus_handle().tab_stop(true),
                notice_focus: cx.focus_handle().tab_stop(true),
                jetbrains_logo: Arc::new(gpui_kit::Image::from_bytes(
                    gpui_kit::ImageFormat::Svg,
                    include_bytes!("../../../assets/icons/jetbrains.svg").to_vec(),
                )),
                sbom_url,
                notice_url,
                color_schemes,
                icons,
                fonts,
                libraries,
            };
            this.set_page(page, window, cx);
            this
        })
    }

    pub(super) fn set_page(
        &mut self,
        page: InfoDialogPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.page = page;
        self.theme_picker =
            (page == InfoDialogPage::Theme).then(|| cx.new(|cx| ThemePicker::new(window, cx)));
        cx.notify();
    }

    pub(super) fn focus(this: &Entity<Self>, window: &mut Window, cx: &mut App) {
        match this.read(cx).theme_picker.clone() {
            Some(picker) => picker.update(cx, |picker, cx| picker.focus(window, cx)),
            None => this.read(cx).focus.clone().focus(window, cx),
        }
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.close_info_dialog(window, cx);
        });
    }

    fn credits_section(
        &self,
        title: &'static str,
        icon: &'static [u8],
        notices: &[DependencyNotice],
        window: &Window,
        cx: &App,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::default().data(icon).size_4())
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(heading_color(cx))
                    .child(title),
            )
            .when(!notices.is_empty(), |section| {
                section.child(self.notice_rows(notices, window, cx))
            })
    }

    fn notice_rows(&self, notices: &[DependencyNotice], window: &Window, cx: &App) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(notices.iter().map(|notice| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h_6()
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(if notice.website.is_empty() {
                                div().child(notice.name.clone()).into_any_element()
                            } else {
                                about_link(
                                    (ElementId::from(notice.name.clone()), "website"),
                                    notice.name.clone(),
                                    notice.website.clone(),
                                    &notice.website_focus,
                                    window,
                                    cx,
                                )
                                .into_any_element()
                            })
                            .when(!notice.attribution.is_empty(), |label| {
                                if notice.name.as_ref() == "GPUI" {
                                    label.child("by").child(self.zed_credit(window, cx))
                                } else {
                                    label.child(notice.attribution.clone())
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(!notice.repository.is_empty(), |links| {
                                links.child(about_link(
                                    (ElementId::from(notice.name.clone()), "source"),
                                    "Repository",
                                    notice.repository.clone(),
                                    &notice.source_focus,
                                    window,
                                    cx,
                                ))
                            })
                            .when(!notice.license_url.is_empty(), |links| {
                                links.child(about_link(
                                    (ElementId::from(notice.name.clone()), "license"),
                                    notice.license.clone(),
                                    notice.license_url.clone(),
                                    &notice.license_focus,
                                    window,
                                    cx,
                                ))
                            }),
                    )
            }))
    }

    fn zed_credit(&self, window: &Window, cx: &App) -> impl IntoElement {
        div()
            .id("zed-credit-focus")
            .cursor_pointer()
            .track_unfocused_cursor()
            .track_focus(&self.zed_focus)
            .when(self.zed_focus.is_focused(window), |link| {
                link.bg(cx.theme().selection.opacity(0.35))
            })
            .on_key_down(|event, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.open_url("https://zed.dev");
                }
            })
            .child(
                Link::new("zed-credit")
                    .href("https://zed.dev")
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .cursor_pointer()
                            .child(
                                Icon::default()
                                    .data(include_bytes!("../../../assets/icons/zed-logo.svg"))
                                    .size_4()
                                    .cursor_pointer(),
                            )
                            .child("Zed Industries"),
                    ),
            )
    }

    fn about(&self, window: &Window, cx: &App) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_2xl()
                    .text_center()
                    .text_color(heading_color(cx))
                    .child("HTTP Client"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(
                        Icon::default()
                            .data(include_bytes!("../../../assets/icons/vcs.svg"))
                            .size_4(),
                    )
                    .child(div().flex_1().min_w_0().child("Version"))
                    .child(env!("CARGO_PKG_VERSION")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(
                        Icon::default()
                            .data(include_bytes!("../../../assets/icons/folder-github.svg"))
                            .size_4(),
                    )
                    .child(div().flex_1().min_w_0().child("Source code"))
                    .child(about_link(
                        "about-repository",
                        "Repository",
                        REPOSITORY,
                        &self.repository_focus,
                        window,
                        cx,
                    ))
                    .child(about_link(
                        "about-license",
                        "Apache-2.0 License",
                        "https://github.com/programingjd/json5-editor/blob/main/LICENSE-APACHE",
                        &self.license_focus,
                        window,
                        cx,
                    )),
            )
            .child(credits_separator(cx))
            .child(
                self.credits_section(
                    "Theme",
                    include_bytes!("../../../assets/icons/palette.svg"),
                    &[],
                    window,
                    cx,
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .italic()
                        .pb_2()
                        .child("Style, colors and icons by")
                        .child(
                            div()
                                .id("jetbrains-link-focus")
                                .cursor_pointer()
                                .track_unfocused_cursor()
                                .track_focus(&self.jetbrains_focus)
                                .on_key_down(|event, window, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                        cx.open_url("https://www.jetbrains.com");
                                    }
                                })
                                .child(
                                    Link::new("jetbrains-link")
                                        .href("https://www.jetbrains.com")
                                        .child(
                                            gpui_kit::img(self.jetbrains_logo.clone())
                                                .size_4()
                                                .cursor_pointer(),
                                        ),
                                ),
                        )
                        .child("JetBrains"),
                )
                .child(self.notice_rows(&self.color_schemes, window, cx))
                .child(self.notice_rows(&self.icons, window, cx)),
            )
            .child(credits_separator(cx))
            .child(self.credits_section(
                "Fonts",
                include_bytes!("../../../assets/icons/font.svg"),
                &self.fonts,
                window,
                cx,
            ))
            .child(credits_separator(cx))
            .child(
                self.credits_section(
                    "Libraries",
                    include_bytes!("../../../assets/icons/library.svg"),
                    &self.libraries,
                    window,
                    cx,
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .italic()
                        .mt_2()
                        .child("Copyright and license notices:")
                        .child(about_link(
                            "about-notice",
                            "NOTICE",
                            self.notice_url.clone(),
                            &self.notice_focus,
                            window,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .italic()
                        .mt_2()
                        .child("Full bill of material:")
                        .child(about_link(
                            "about-bom",
                            "SBOM",
                            self.sbom_url.clone(),
                            &self.bom_focus,
                            window,
                            cx,
                        )),
                ),
            )
    }

    fn shortcuts(&self, cx: &App) -> Div {
        let mac = is_mac_platform();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(SHORTCUT_SECTIONS.iter().map(|(title, icon, rows)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(credits_separator(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(Icon::default().data(icon).size_4())
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(heading_color(cx))
                                    .child(*title),
                            )
                            .children(rows.iter().map(|shortcut| {
                                let keys = shortcut.keys(mac);
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .min_h_6()
                                    .text_xs()
                                    .child(div().flex_1().min_w_0().child(shortcut.label))
                                    .child(
                                        key_hint(&keys)
                                            .text_size(px(11.))
                                            .max_w(gpui_kit::relative(0.6)),
                                    )
                            })),
                    )
            }))
    }
}

fn overlay_background(cx: &App) -> Hsla {
    cx.theme()
        .highlight_theme
        .style
        .editor_background
        .unwrap_or(cx.theme().background)
}

fn heading_color(cx: &App) -> Hsla {
    cx.theme()
        .popover_foreground
        .mix(cx.theme().foreground, 0.65)
}

fn credits_separator(cx: &App) -> Div {
    let color = cx
        .theme()
        .highlight_theme
        .style
        .editor_invisible
        .unwrap_or_else(|| cx.theme().border.opacity(0.85))
        .opacity(0.5);
    div().w_full().h(px(1.)).flex_shrink_0().bg(color)
}

pub(super) fn about_link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    url: impl Into<SharedString>,
    focus: &FocusHandle,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let id = id.into();
    let url = url.into();
    let keyboard_url = url.clone();
    div()
        .id((id.clone(), "keyboard"))
        .cursor_pointer()
        .track_unfocused_cursor()
        .track_focus(focus)
        .text_xs()
        .when(focus.is_focused(window), |link| {
            link.bg(cx.theme().selection.opacity(0.35))
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                cx.stop_propagation();
                cx.open_url(&keyboard_url);
            }
        })
        .child(Link::new(id).href(url).cursor_pointer().child(label.into()))
}

impl Render for InfoDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_about = self.page == InfoDialogPage::About;
        let title = self.page.title();
        let (width, padding) = match self.page {
            InfoDialogPage::Theme => theme_picker::panel_size(window),
            InfoDialogPage::About | InfoDialogPage::Shortcuts => (36., 3.),
        };
        let content: AnyElement = match self.page {
            InfoDialogPage::About => self.about(window, cx).into_any_element(),
            InfoDialogPage::Shortcuts => self.shortcuts(cx).into_any_element(),
            InfoDialogPage::Theme => div().children(self.theme_picker.clone()).into_any_element(),
        };
        let panel = div()
            .id("http-client-info-panel")
            .role(Role::Dialog)
            .aria_label(if is_about { "About HTTP Client" } else { title })
            .relative()
            .my_auto()
            .w(rems(width))
            .max_w_full()
            .flex_shrink_0()
            .py_12()
            .px(rems(padding))
            .bg(overlay_background(cx))
            .border_1()
            .border_color(cx.theme().border.opacity(0.5))
            .rounded(cx.theme().radius)
            .font_family(cx.theme().font_family.clone())
            .text_color(cx.theme().popover_foreground)
            .flex()
            .flex_col()
            .gap_4()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.close(window, cx);
                }
            }))
            .when(!is_about, |panel| {
                panel.child(
                    div()
                        .w_full()
                        .text_2xl()
                        .text_center()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(heading_color(cx))
                        .child(title),
                )
            })
            .child(content)
            .child(
                Button::new("close-information")
                    .absolute()
                    .top_2()
                    .right_2()
                    .cursor_pointer()
                    .with_size(Size::Small)
                    .custom(toolbar_button_style(cx))
                    .rounded(ButtonRounded::Small)
                    .size(rems(2.25))
                    .p(rems(0.46875))
                    .child(
                        Icon::default()
                            .data(include_bytes!("../../../assets/icons/close.svg"))
                            .size(rems(1.3125))
                            .cursor_pointer(),
                    )
                    .accessibility_label("Close dialog")
                    .tooltip_with(|window, cx| {
                        shortcut_tooltip("Close dialog", "Escape", window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(window, cx);
                    })),
            )
            .focus_trap("http-client-info-focus", &self.focus);
        let page = div()
            .size_full()
            .overflow_y_scrollbar()
            .id("http-client-info-page")
            .flex()
            .flex_col()
            .items_center()
            .p_4()
            .child(panel);
        crate::buttons::modal_overlay("http-client-info-backdrop", page, window, cx)
    }
}
