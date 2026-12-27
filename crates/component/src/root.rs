//! Editor window presentation: input registration, text selection and tooltips.
use crate::context_menu::ContextMenuOverlay;
use crate::{
    ActiveTheme, input::AnyInputState, tooltip::tooltip_renderer,
    touch_selection::WindowTouchSelectionOverlay,
};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, DispatchPhase, Entity, GlobalElementId,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, Styled, Subscription, WeakEntity, Window, canvas, div,
};
use gpui_base::{TextSelection, TextSelectionScopeId};

pub(crate) fn init(cx: &mut App) {
    gpui_base::Root::register_plugin::<WindowStateHost>(cx, WindowStateHost::new);
}

struct WindowStateHost {
    state: Entity<WindowState>,
    _observe: Subscription,
    _release: Subscription,
}

impl WindowStateHost {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| WindowState::new(window, cx));
        let _observe = cx.observe(&state, |_, _, cx| cx.notify());
        let window_id = window.window_handle().window_id();
        cx.default_global::<WindowStates>()
            .0
            .insert(window_id, state.downgrade());
        // A window whose root is replaced builds the new host before the old
        // one is released: remove the entry only while it is still this
        // host's own, or the new root is left without its window state.
        let _release = cx.on_release(move |this, cx| {
            if cx.has_global::<WindowStates>() {
                let states = &mut cx.global_mut::<WindowStates>().0;
                if states
                    .get(&window_id)
                    .is_some_and(|state| state.entity_id() == this.state.entity_id())
                {
                    states.remove(&window_id);
                }
            }
        });
        Self {
            state,
            _observe,
            _release,
        }
    }
}

#[derive(Default)]
struct WindowStates(std::collections::HashMap<gpui::WindowId, WeakEntity<WindowState>>);

impl gpui::Global for WindowStates {}

impl Render for WindowStateHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.state.clone()
    }
}
#[derive(Default)]
struct ContextMenuClaim {
    armed: bool,
    opened: bool,
    input_gesture: bool,
}
pub(crate) struct WindowState {
    pub(super) focused_input: Option<AnyInputState>,
    tooltip_overlay: Entity<gpui_base::TooltipOverlay>,
    tooltip_hovered_trigger: Option<GlobalElementId>,
    tooltip_trigger_lifetime: std::rc::Weak<()>,
    tooltip_pressed_trigger: Option<Bounds<Pixels>>,
    context_menu_overlay: Entity<ContextMenuOverlay>,
    context_menu_claim: ContextMenuClaim,
    touch_selection_overlay: Entity<WindowTouchSelectionOverlay>,
}
impl WindowState {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focused_input: None,
            tooltip_hovered_trigger: None,
            tooltip_trigger_lifetime: std::rc::Weak::new(),
            tooltip_pressed_trigger: None,
            context_menu_overlay: cx.new(|_| ContextMenuOverlay::new()),
            context_menu_claim: ContextMenuClaim::default(),
            tooltip_overlay: cx
                .new(|_| gpui_base::TooltipOverlay::new().render_with(tooltip_renderer())),
            touch_selection_overlay: cx.new(|cx| WindowTouchSelectionOverlay::new(window, cx)),
        }
    }
    pub(crate) fn entity(window: &Window, cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<WindowStates>()?
            .0
            .get(&window.window_handle().window_id())?
            .upgrade()
    }
    pub(crate) fn active_text_selection_scope(&self) -> TextSelectionScopeId {
        TextSelectionScopeId::default()
    }
    pub(crate) fn try_read<'a>(window: &Window, cx: &'a App) -> Option<&'a Self> {
        Self::entity(window, cx).map(|root| root.read(cx))
    }
    pub(crate) fn try_update<R>(
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> R,
    ) -> Option<R> {
        Some(Self::entity(window, cx)?.update(cx, |state, cx| f(state, window, cx)))
    }
    pub(crate) fn read<'a>(window: &Window, cx: &'a App) -> &'a Self {
        Self::try_read(window, cx).expect("initialize editor components before opening the window")
    }
    pub(crate) fn tooltip_overlay(
        window: &Window,
        cx: &App,
    ) -> Option<Entity<gpui_base::TooltipOverlay>> {
        Some(Self::try_read(window, cx)?.tooltip_overlay.clone())
    }
    pub(crate) fn tooltip_overlay_for_trigger(
        trigger: &GlobalElementId,
        lifetime: std::rc::Weak<()>,
        hovered: bool,
        window: &Window,
        cx: &mut App,
    ) -> Option<Entity<gpui_base::TooltipOverlay>> {
        Self::entity(window, cx)?.update(cx, |state, _| {
            if hovered {
                state.tooltip_hovered_trigger = Some(trigger.clone());
                state.tooltip_trigger_lifetime = lifetime;
            } else if state.tooltip_hovered_trigger.as_ref() == Some(trigger) {
                state.tooltip_hovered_trigger = None;
                state.tooltip_trigger_lifetime = std::rc::Weak::new();
            } else {
                return None;
            }
            Some(state.tooltip_overlay.clone())
        })
    }

    fn dismiss_removed_tooltip(state: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let Some(trigger) = state.read(cx).tooltip_hovered_trigger.clone() else {
            return;
        };
        let state = state.downgrade();
        // Defer until GPUI has retained this frame's element states and dropped
        // absent ones. A reused cached subtree keeps its trigger alive.
        window.defer(cx, move |_, cx| {
            let Some(state) = state.upgrade() else {
                return;
            };
            let removed = {
                let state = state.read(cx);
                state.tooltip_hovered_trigger.as_ref() == Some(&trigger)
                    && state.tooltip_trigger_lifetime.upgrade().is_none()
            };
            if !removed {
                return;
            }
            state.update(cx, |state, cx| {
                state.tooltip_hovered_trigger = None;
                state.tooltip_trigger_lifetime = std::rc::Weak::new();
                state
                    .tooltip_overlay
                    .update(cx, |overlay, cx| overlay.hide(cx));
            });
        });
    }

    pub(crate) fn press_tooltip_trigger(bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        Self::try_update(window, cx, |state, _, _| {
            state.tooltip_pressed_trigger = Some(bounds);
        });
    }

    pub(crate) fn is_tooltip_trigger_pressed(
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> bool {
        Self::try_read(window, cx)
            .is_some_and(|state| state.tooltip_pressed_trigger == Some(bounds))
    }

    fn tooltip_press_listener(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let state = cx.entity().downgrade();
        let press_state = state.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    let pressed_elsewhere = state
                        .read(cx)
                        .tooltip_pressed_trigger
                        .is_some_and(|bounds| !bounds.contains(&event.position));
                    if pressed_elsewhere {
                        state.update(cx, |state, _| state.tooltip_pressed_trigger = None);
                    }
                });
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let Some(state) = press_state.upgrade() else {
                        return;
                    };
                    let overlay = state.read(cx).tooltip_overlay.clone();
                    overlay.update(cx, |overlay, cx| overlay.hide(cx));
                });
            },
        )
    }

    pub(crate) fn context_menu_overlay(
        window: &Window,
        cx: &App,
    ) -> Option<Entity<ContextMenuOverlay>> {
        Some(Self::try_read(window, cx)?.context_menu_overlay.clone())
    }

    pub(crate) fn arm_context_menu(window: &mut Window, cx: &mut App) {
        Self::try_update(window, cx, |state, _, _| {
            state.context_menu_claim.armed = true;
            state.context_menu_claim.input_gesture = true;
        });
    }

    pub(crate) fn take_input_context_menu_gesture(window: &mut Window, cx: &mut App) -> bool {
        Self::try_update(window, cx, |state, _, _| {
            std::mem::take(&mut state.context_menu_claim.input_gesture)
        })
        .unwrap_or(true)
    }

    pub(crate) fn mark_context_menu_opened(window: &mut Window, cx: &mut App) {
        Self::try_update(window, cx, |state, _, _| {
            state.context_menu_claim.opened = true;
        });
    }

    pub(crate) fn clear_context_menu_opened(window: &mut Window, cx: &mut App) {
        Self::try_update(window, cx, |state, _, _| {
            state.context_menu_claim.opened = false;
        });
    }

    fn reset_context_menu_claim(window: &mut Window, cx: &mut App) {
        Self::try_update(window, cx, |state, _, _| {
            state.context_menu_claim = ContextMenuClaim::default();
        });
    }

    fn disarm_context_menu_claim(window: &mut Window, cx: &mut App) {
        Self::try_update(window, cx, |state, _, _| {
            state.context_menu_claim.armed = false;
        });
    }

    pub(crate) fn consume_context_menu_claim(window: &mut Window, cx: &mut App) -> bool {
        Self::try_update(window, cx, |state, _, _| {
            // Preserve `input_gesture` for platforms where `contextmenu` fires
            // before `pointerup` so the release can still open the input menu.
            let armed = std::mem::take(&mut state.context_menu_claim.armed);
            let opened = std::mem::take(&mut state.context_menu_claim.opened);
            armed || opened
        })
        .unwrap_or(false)
    }
}
impl gpui_base::RootPlugin for WindowStateHost {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        WindowState::dismiss_removed_tooltip(&self.state, window, cx);
        window.set_rem_size(cx.theme().font_size);
        let scope = self.state.read(cx).active_text_selection_scope();
        TextSelection::activate_scope(scope, window, cx);
    }
    fn style(&self, surface: &mut gpui::Stateful<gpui::Div>, _: &mut Window, cx: &mut App) {
        use gpui::Refineable as _;
        surface.style().refine(
            &gpui::StyleRefinement::default()
                .font_family(cx.theme().font_family.clone())
                .bg(cx.theme().tokens.background)
                .text_color(cx.theme().foreground),
        );
        // Text starts on the right in a right-to-left interface; elements
        // that set their own alignment keep it.
        if gpui_base::LayoutDirection::global(cx).is_rtl() {
            surface.style().text.text_align = Some(gpui::TextAlign::Right);
        }
    }
    fn decorate(
        &self,
        surface: AnyElement,
        _: &gpui_base::Root,
        _: &mut Window,
        _: &mut App,
    ) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .capture_key_down(|_, window, cx| {
                WindowState::reset_context_menu_claim(window, cx);
            })
            .child(div().absolute().size_0().child(canvas(
                |_, _, _| {},
                |_, _, window, _| {
                    window.on_mouse_event(|_: &MouseDownEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            WindowState::reset_context_menu_claim(window, cx);
                        }
                    });
                    window.on_mouse_event(|event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Right {
                            WindowState::disarm_context_menu_claim(window, cx);
                        }
                    });
                },
            )))
            .child(surface)
    }

    fn has_open_layers(&self, _cx: &App) -> bool {
        false
    }
}
impl Render for WindowState {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .child(self.touch_selection_overlay.clone())
            .child(self.tooltip_overlay.clone())
            .child(self.tooltip_press_listener(cx))
            .child(self.context_menu_overlay.clone())
    }
}
