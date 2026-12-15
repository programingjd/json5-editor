//! The editor's local facade over its retained GPUI Kit components and GPUI.
#[doc(hidden)]
pub use crate as gpui;
pub use ::gpui::*;
// Kit-only consumers must keep facade-aware macro paths.
// `gpui_macros` is the `gpui-pre-macros` snapshot, whose expansion names GPUI
// through this crate; official `gpui-macros` emits `::gpui::`.
#[cfg(any(feature = "inspector", debug_assertions))]
pub use gpui_macros::derive_inspector_reflection;
pub use gpui_macros::{
    Action, AppContext, IntoElement, Render, VisualContext, bench, border_style_methods,
    box_shadow_style_methods, cursor_style_methods, margin_style_methods, overflow_style_methods,
    padding_style_methods, position_style_methods, register_action, style_helpers, test,
    visibility_style_methods,
};
pub use ::gpui_base as base;
pub use ::gpui_component as component;
pub use ::gpui_kit_assets as assets;
pub use ::gpui_web as web;

pub fn init(cx: &mut App) {
    component::init(cx);
}

/// Opens a window whose content is wrapped in a [`base::Root`].
///
/// Like [`App::open_window`], the window opens asynchronously: the returned
/// task resolves once it is open. Dropping a pending task cancels the
/// request, so `.detach()` it (or `.detach_and_log_err(cx)`) when nothing
/// needs the result. In an async context, call this inside `cx.update`.
pub fn open_window<V: Render>(
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> Task<Result<(AnyWindowHandle, Entity<V>)>> {
    let built = std::rc::Rc::new(std::cell::RefCell::new(None));
    let window = cx.open_window(options, {
        let built = built.clone();
        move |window, cx| {
            let view = build(window, cx);
            *built.borrow_mut() = Some(view.clone());
            cx.new(|cx| base::Root::new(view, window, cx))
        }
    });
    cx.spawn(async move |_| {
        let window = window.await?;
        let view = built
            .borrow_mut()
            .take()
            .expect("open_window ran its build closure");
        Ok((window.into(), view))
    })
}

#[macro_export]
macro_rules! actions {
    ($namespace:path, [ $( $(#[$attr:meta])* $name:ident),* $(,)? ]) => {
        $(#[derive(::std::clone::Clone, ::std::cmp::PartialEq, ::std::default::Default,
            ::std::fmt::Debug, $crate::Action)]
        #[action(namespace = $namespace)] $(#[$attr])* pub struct $name;)*
    };
}
