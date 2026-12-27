use gpui_kit::base::input::InputEvent;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, Size,
    input::InputState,
    popover::{Popover, PopoverState},
};
use gpui_kit::{
    Anchor, App, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _, rems,
};
use js_sys::Date;
use wasm_bindgen::JsValue;

use crate::{
    buttons::{action_button, field_button, field_button_icon, field_input},
    request_fields::param_field,
};

const PREVIOUS: &[u8] = include_bytes!("../../../assets/icons/chevron-left.svg");
const NEXT: &[u8] = include_bytes!("../../../assets/icons/chevron-right.svg");
const OPEN: &[u8] = include_bytes!("../../../assets/icons/chevron-down.svg");
const CLEAR: &[u8] = include_bytes!("../../../assets/icons/close.svg");
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone, Copy)]
struct CalendarMonth {
    year: u16,
    month: u8,
}

impl CalendarMonth {
    fn today() -> Self {
        let date = Date::new_0();
        Self {
            year: date.get_full_year() as u16,
            month: date.get_month() as u8 + 1,
        }
    }

    fn for_input(value: &str) -> Option<Self> {
        let year = value.get(..4)?.parse().ok()?;
        let month = value.get(5..7)?.parse().ok()?;
        let day = value.get(8..10)?.parse().ok()?;
        let calendar = Self { year, month };
        ((1..=12).contains(&month)
            && (1..=calendar.days()).contains(&day)
            && calendar.date(day) == value)
            .then_some(calendar)
    }

    fn date(self, day: u8) -> String {
        format!("{:04}-{:02}-{day:02}", self.year, self.month)
    }

    fn first_weekday(self) -> usize {
        let midnight = Date::parse(&format!("{}T00:00:00Z", self.date(1)));
        Date::new(&JsValue::from_f64(midnight)).get_utc_day() as usize
    }

    fn days(self) -> u8 {
        match self.month {
            2 if self.year.is_multiple_of(4)
                && (!self.year.is_multiple_of(100) || self.year.is_multiple_of(400)) =>
            {
                29
            }
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    fn shifted(self, delta: i32) -> Option<Self> {
        let index = i32::from(self.year) * 12 + i32::from(self.month) - 1 + delta;
        (0..120_000).contains(&index).then(|| Self {
            year: (index / 12) as u16,
            month: (index % 12) as u8 + 1,
        })
    }
}

pub(super) struct DateField {
    input: Entity<InputState>,
    section: &'static str,
    bound: &'static str,
    month: CalendarMonth,
    show_validation: bool,
}

impl DateField {
    pub(super) fn new(
        section: &'static str,
        bound: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD"));
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.show_validation = true;
                cx.notify();
            }
        })
        .detach();
        Self {
            input,
            section,
            bound,
            month: CalendarMonth::today(),
            show_validation: false,
        }
    }

    pub(super) fn value(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    pub(super) fn is_invalid(&self, cx: &App) -> bool {
        let value = self.value(cx);
        let value = value.trim();
        !value.is_empty() && CalendarMonth::for_input(value).is_none()
    }

    pub(super) fn reveal_validation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_validation = true;
        let focus = self.input.read(cx).focus_handle(cx);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    fn calendar(
        &self,
        owner: &WeakEntity<Self>,
        popover: &WeakEntity<PopoverState>,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let month = self.month;
        let first = month.first_weekday();
        let selected = self.value(cx);
        let today = CalendarMonth::today().date(Date::new_0().get_date() as u8);
        let muted = cx.theme().muted_foreground;
        let nav = |delta, id, icon, label| {
            let owner = owner.clone();
            action_button(id, cx)
                .with_size(Size::Small)
                .icon(Icon::default().data(icon))
                .accessibility_label(label)
                .tooltip(label)
                .disabled(month.shifted(delta).is_none())
                .on_click(move |_, _, cx| {
                    let _ = owner.update(cx, |field, cx| {
                        if let Some(month) = field.month.shifted(delta) {
                            field.month = month;
                            cx.notify();
                        }
                    });
                })
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(nav(-1, "previous-month", PREVIOUS, "Previous month"))
                    .child(format!(
                        "{} {}",
                        MONTHS[usize::from(month.month - 1)],
                        month.year
                    ))
                    .child(nav(1, "next-month", NEXT, "Next month")),
            )
            .child(
                div()
                    .flex()
                    .children(["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"].into_iter().map(
                        |weekday| {
                            div()
                                .size_7()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(muted)
                                .child(weekday)
                        },
                    )),
            )
            .children(
                (0..(first + usize::from(month.days())).div_ceil(7)).map(|week| {
                    div().flex().children((0..7).map(|weekday| {
                        let cell = week * 7 + weekday;
                        div().size_7().when(
                            (first..first + usize::from(month.days())).contains(&cell),
                            |cell_view| {
                                let day = (cell - first + 1) as u8;
                                let value = month.date(day);
                                let owner = owner.clone();
                                let popover = popover.clone();
                                cell_view.child(
                                    action_button(("calendar-day", cell), cx)
                                        .with_size(Size::Small)
                                        .size_7()
                                        .px_0()
                                        .label(day.to_string())
                                        .accessibility_label(value.clone())
                                        .selected(value == selected.as_str())
                                        .when(value == today, |button| {
                                            button.border_1().border_color(cx.theme().border)
                                        })
                                        .on_click(move |_, window, cx| {
                                            let _ = owner.update(cx, |field, cx| {
                                                field.input.update(cx, |input, cx| {
                                                    input.set_value(value.clone(), window, cx)
                                                });
                                            });
                                            let _ = popover
                                                .update(cx, |state, cx| state.dismiss(window, cx));
                                            window.refresh();
                                        }),
                                )
                            },
                        )
                    }))
                }),
            )
    }
}

impl Render for DateField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = format!("{} {}", self.section, self.bound.to_lowercase());
        let owner = cx.weak_entity();
        let has_value = !self.value(cx).is_empty();
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let invalid = self.show_validation && self.is_invalid(cx);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().child(self.bound))
            .child(
                div().flex().child(
                    param_field(false, cx)
                        .when(invalid, |field| field.border_color(danger))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(field_input(&self.input, label.clone())),
                        )
                        .child(
                            Popover::new("request-date-calendar")
                                .anchor(Anchor::TopRight)
                                .p_2()
                                .trigger(
                                    field_button("show-calendar", cx)
                                        .with_size(Size::Small)
                                        .cursor_pointer()
                                        .accessibility_label(format!("Choose {label}"))
                                        .tooltip("Open calendar")
                                        .child(field_button_icon(
                                            OPEN,
                                            rems(0.75),
                                            muted,
                                            true,
                                            cx,
                                        )),
                                )
                                .on_open_change(cx.listener(|this, open, _, cx| {
                                    if *open {
                                        this.month =
                                            CalendarMonth::for_input(this.value(cx).trim())
                                                .unwrap_or_else(CalendarMonth::today);
                                        cx.notify();
                                    }
                                }))
                                .content(move |_, _, cx| {
                                    div().when_some(owner.upgrade(), |view, entity| {
                                        view.child(entity.read(cx).calendar(
                                            &owner,
                                            &cx.weak_entity(),
                                            cx,
                                        ))
                                    })
                                }),
                        )
                        .child(
                            field_button("clear-date", cx)
                                .with_size(Size::Small)
                                .cursor_pointer()
                                .disabled(!has_value)
                                .accessibility_label(format!("Clear {label}"))
                                .tooltip("Clear date")
                                .child(field_button_icon(CLEAR, rems(0.75), muted, has_value, cx))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.input
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                })),
                        ),
                ),
            )
            .when(invalid, |field| {
                field.child(
                    div()
                        .text_xs()
                        .text_color(danger)
                        .child("Enter a valid date in YYYY-MM-DD format."),
                )
            })
    }
}
