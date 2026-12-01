use std::rc::Rc;

use gpui::{
    App, DefiniteLength, Entity, IntoElement, RenderOnce, SharedString, StyleRefinement, Styled,
    Window, prelude::FluentBuilder as _, relative,
};

use super::{EditorState, GutterStyle, Input};
use crate::context_menu::ContextMenu;
use crate::{ActiveTheme as _, RoleOverride, StyledExt as _};

const EDITOR_LINE_HEIGHT: f32 = 1.5;

#[derive(IntoElement)]
pub struct Editor {
    state: Entity<EditorState>,
    gutter_style: GutterStyle,
    style: StyleRefinement,
    height: Option<DefiniteLength>,
    appearance: bool,
    bordered: bool,
    disabled: bool,
    readonly: bool,
    tab_index: isize,
    role: RoleOverride,
    aria_label: Option<SharedString>,

    context_menu_builder: Option<Rc<dyn Fn(ContextMenu, &mut Window, &mut App) -> ContextMenu>>,

    paste_handler: Option<Rc<dyn Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool>>,
    highlight_style_resolver: Option<gpui_base::input::SharedHighlightStyleResolver>,
}

impl Editor {
    /// Override syntax and semantic text presentation for this input.
    pub fn highlight_style_resolver(
        mut self,
        resolver: gpui_base::input::SharedHighlightStyleResolver,
    ) -> Self {
        self.highlight_style_resolver = Some(resolver);
        self
    }

    pub fn new(state: &Entity<EditorState>) -> Self {
        Self {
            state: state.clone(),
            gutter_style: GutterStyle::default(),
            style: StyleRefinement::default(),
            height: None,
            appearance: true,
            bordered: true,
            disabled: false,
            readonly: false,
            tab_index: 0,
            role: RoleOverride::default(),
            aria_label: None,
            context_menu_builder: None,
            paste_handler: None,
            highlight_style_resolver: None,
        }
    }

    /// Overrides specified line-number properties for this editor.
    ///
    /// Omitting this on a later render restores the inherited defaults.
    pub fn gutter_style(mut self, style: GutterStyle) -> Self {
        self.gutter_style.apply_overrides(style);
        self
    }

    pub fn h(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.height = Some(height.into());
        self
    }

    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn readonly(mut self, readonly: bool) -> Self {
        self.readonly = readonly;
        self
    }

    pub fn tab_index(mut self, index: isize) -> Self {
        self.tab_index = index;
        self
    }

    pub fn role(mut self, role: impl Into<RoleOverride>) -> Self {
        self.role = role.into();
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Replace the built-in context menu shown on right-click.
    ///
    /// The closure receives an empty menu and returns the one to show, so it
    /// decides entirely what appears — the default items are not added, unless
    /// it adds them with [`super::default_context_menu`]. It shows only while
    /// the state's context menu is enabled, which is the default. Read the
    /// state's `context_menu_hit()` to tell a right-click on the gutter from one
    /// on the text.
    pub fn context_menu(
        mut self,
        f: impl Fn(ContextMenu, &mut Window, &mut App) -> ContextMenu + 'static,
    ) -> Self {
        self.context_menu_builder = Some(Rc::new(f));
        self
    }

    pub fn on_paste(
        mut self,
        handler: impl Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.paste_handler = Some(Rc::new(handler));
        self
    }
}

impl Styled for Editor {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Editor {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        Input::from_state(self.state.clone())
            .gutter_style(self.gutter_style)
            .when_some(self.highlight_style_resolver, |input, resolver| {
                input.highlight_style_resolver(resolver)
            })
            // Source code wants a monospace font at a code size, and rows that
            // follow that size. These come first so that a text style set on
            // this editor refines over them: `.text_sm()` and `.font_family()`
            // keep working.
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(cx.theme().mono_font_size)
            .line_height(relative(EDITOR_LINE_HEIGHT))
            .appearance(self.appearance)
            .bordered(self.bordered)
            .focus_bordered(false)
            .disabled(self.disabled)
            .readonly(self.readonly)
            .tab_index(self.tab_index)
            .role(self.role)
            .when_some(self.height, |this, height| this.h(height))
            .when_some(self.aria_label, |this, label| this.aria_label(label))
            .when_some(self.context_menu_builder, |this, build| {
                this.context_menu(move |menu, window, cx| build(menu, window, cx))
            })
            .when_some(self.paste_handler, |this, handler| {
                this.on_paste(move |item, window, cx| handler(item, window, cx))
            })
            .refine_style(&self.style)
    }
}
