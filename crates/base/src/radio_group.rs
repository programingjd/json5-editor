use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Axis, Bounds, ClickEvent, Div, Element, ElementId, FocusHandle,
    GlobalElementId, InspectorElementId, InteractiveElement, Interactivity, IntoElement,
    KeyDownEvent, KeyboardClickEvent, LayoutId, ParentElement, Pixels, RenderOnce, Role, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, accesskit, div,
};
use smallvec::SmallVec;

use crate::{LayoutDirection, StyledExt as _};

pub(crate) type ChangeHandler = Rc<dyn Fn(bool, &ClickEvent, &mut Window, &mut App)>;

/// An unstyled container for a set of radio elements.
///
/// Selection stays with the child radios: the application decides which radio
/// is checked and what checking one does. The group supplies the radio-group
/// semantics and the keyboard contract of the ARIA radio group pattern:
///
/// - The group is one tab stop. `Tab` enters it on the checked radio (the
///   first enabled radio when none is checked) and leaves it with the next
///   `Tab`.
/// - Down and Right move focus to the next enabled radio, Up and Left to the
///   previous one, in either axis, wrapping at both ends. In a right-to-left
///   layout Left and Right swap.
/// - Moving with an arrow also checks the radio: its `on_change(true)` runs.
/// - Space checks the focused radio when it is unchecked.
/// - Disabled radios are skipped and never take focus from the keyboard.
///
/// Inside a group, the group decides each radio's tab stop: `tab_index` and
/// `tab_stop` set on a radio apply only to a standalone radio.
#[derive(IntoElement)]
pub struct RadioGroup {
    id: ElementId,
    base: Stateful<Div>,
    style: StyleRefinement,
    axis: Axis,
    synthetic_children: Option<Box<dyn FnOnce(&mut gpui::A11ySubtreeBuilder)>>,
    children: SmallVec<[AnyElement; 4]>,
}

impl RadioGroup {
    pub fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            base: div().id(id.clone()),
            id,
            style: StyleRefinement::default(),
            axis: Axis::Vertical,
            synthetic_children: None,
            children: SmallVec::new(),
        }
    }

    /// Sets the semantic axis of the group.
    ///
    /// Assistive technology hears this orientation. The arrow keys work the
    /// same way in both axes, as the radio group pattern asks.
    pub fn axis(mut self, axis: Axis) -> Self {
        self.axis = axis;
        self
    }
}

/// A radio registered with its group during the group's layout, in tree order.
pub(crate) struct RadioEntry {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) checked: bool,
    pub(crate) disabled: bool,
    pub(crate) on_change: Option<ChangeHandler>,
    pub(crate) size_of_set: Option<usize>,
}

#[derive(Default)]
pub(crate) struct RadioRegistry {
    entries: Vec<RadioEntry>,
    /// The radio that is the group's single tab stop, chosen after the last
    /// layout. Radios read it while they render.
    stop: Option<FocusHandle>,
}

impl RadioRegistry {
    /// The registry of the radio group currently laying out, if any.
    pub(crate) fn current() -> Option<RadioRegistryRef> {
        RADIO_GROUP_STACK.with(|stack| stack.borrow().last().cloned())
    }

    pub(crate) fn is_stop(&self, focus_handle: &FocusHandle) -> bool {
        self.stop.as_ref() == Some(focus_handle)
    }

    pub(crate) fn register(&mut self, entry: RadioEntry) {
        self.entries.push(entry);
    }
}

pub(crate) type RadioRegistryRef = Rc<RefCell<RadioRegistry>>;

thread_local! {
    static RADIO_GROUP_STACK: RefCell<Vec<RadioRegistryRef>> = const { RefCell::new(Vec::new()) };
}

/// Wraps a radio group so the radios rendered while it lays out register with
/// it, the same way [`crate::Tabs`] collects its tabs: radios nested in
/// wrappers still count, and the registry matches what was rendered last.
struct RadioGroupScope {
    registry: RadioRegistryRef,
    inner: AnyElement,
}

impl Element for RadioGroupScope {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.registry.borrow_mut().entries.clear();
        RADIO_GROUP_STACK.with(|stack| stack.borrow_mut().push(self.registry.clone()));
        let layout_id = self.inner.request_layout(window, cx);
        RADIO_GROUP_STACK.with(|stack| stack.borrow_mut().pop());
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if sync_tab_stop(&self.registry, window) {
            // `window.refresh()` is ignored while drawing, so schedule the
            // follow-up refresh on the next frame for radios to pick up the stop.
            window.on_next_frame(|window, _| window.refresh());
        }
        self.inner.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(window, cx);
    }
}

/// Make exactly one enabled radio the group's tab stop: the focused radio
/// while the group has focus, otherwise the checked radio, otherwise the first.
/// Returns `true` when the chosen stop changed and radios need another render.
fn sync_tab_stop(registry: &RadioRegistryRef, window: &Window) -> bool {
    let mut registry = registry.borrow_mut();
    let enabled = |entry: &&RadioEntry| !entry.disabled;
    let stop = registry
        .entries
        .iter()
        .filter(enabled)
        .find(|entry| entry.focus_handle.is_focused(window))
        .or_else(|| registry.entries.iter().filter(enabled).find(|e| e.checked))
        .or_else(|| registry.entries.iter().find(|entry| !entry.disabled))
        .map(|entry| entry.focus_handle.clone());

    if registry.stop != stop {
        registry.stop = stop;
        true
    } else {
        false
    }
}

enum Step {
    Next,
    Previous,
}

fn handle_key_down(
    registry: &RadioRegistryRef,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    // A parent that already handled the key (Questionnaire moves its own
    // radio cards in the capture phase) owns it.
    if event.keystroke.modifiers.modified() || window.default_prevented() {
        return;
    }
    let rtl = LayoutDirection::global(cx).is_rtl();
    let step = match event.keystroke.key.as_str() {
        "down" => Step::Next,
        "up" => Step::Previous,
        "right" if rtl => Step::Previous,
        "right" => Step::Next,
        "left" if rtl => Step::Next,
        "left" => Step::Previous,
        _ => return,
    };

    let (target, on_change) = {
        let entries = &registry.borrow().entries;
        let Some(current) = entries
            .iter()
            .position(|entry| entry.focus_handle.is_focused(window))
        else {
            return;
        };
        let enabled: Vec<usize> = (0..entries.len())
            .filter(|&ix| !entries[ix].disabled)
            .collect();
        let (Some(&first), Some(&last)) = (enabled.first(), enabled.last()) else {
            return;
        };
        let target = match step {
            Step::Next => enabled
                .iter()
                .copied()
                .find(|&ix| ix > current)
                .unwrap_or(first),
            Step::Previous => enabled
                .iter()
                .rev()
                .copied()
                .find(|&ix| ix < current)
                .unwrap_or(last),
        };
        let entry = &entries[target];
        let on_change = (!entry.checked).then(|| entry.on_change.clone()).flatten();
        (entry.focus_handle.clone(), on_change)
    };

    cx.stop_propagation();
    window.prevent_default();
    window.focus(&target, cx);
    if sync_tab_stop(registry, window) {
        window.refresh();
    }
    // Selection follows focus in a radio group. The handler runs after the
    // registry borrow ends, because it usually rerenders the group.
    if let Some(on_change) = on_change {
        let event = ClickEvent::Keyboard(KeyboardClickEvent::default());
        on_change(true, &event, window, cx);
    }
}

impl Styled for RadioGroup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for RadioGroup {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl InteractiveElement for RadioGroup {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for RadioGroup {
    fn a11y_synthetic_children(
        mut self,
        f: impl FnOnce(&mut gpui::A11ySubtreeBuilder) + 'static,
    ) -> Self {
        self.synthetic_children = Some(Box::new(f));
        self
    }
}

impl RenderOnce for RadioGroup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            base,
            style,
            axis,
            synthetic_children,
            children,
        } = self;

        // The registry outlives the frame so the key handler sees the radios
        // rendered last, in the order the user sees them.
        let registry = window
            .use_keyed_state(id, cx, |_, _| RadioRegistryRef::default())
            .read(cx)
            .clone();
        let key_handler = {
            let registry = registry.clone();
            move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
                handle_key_down(&registry, event, window, cx);
            }
        };

        RadioGroupScope {
            registry: registry.clone(),
            inner: radio_group(base, axis)
                .on_key_down(key_handler)
                // The items register during layout. Use their declared total
                // since the group may render only part of the set.
                .a11y_synthetic_children(move |builder| {
                    let entries = &registry.borrow().entries;
                    if let Some(size) = entries.iter().find_map(|entry| entry.size_of_set) {
                        builder.parent_node().set_size_of_set(size);
                    }
                    if let Some(build) = synthetic_children {
                        build(builder);
                    }
                })
                .children(children)
                .refine_style(&style)
                .into_any_element(),
        }
    }
}

/// The group's own semantics: its role and orientation.
fn radio_group(base: Stateful<Div>, axis: Axis) -> Stateful<Div> {
    base.role(Role::RadioGroup).aria_orientation(match axis {
        Axis::Horizontal => accesskit::Orientation::Horizontal,
        Axis::Vertical => accesskit::Orientation::Vertical,
    })
}
