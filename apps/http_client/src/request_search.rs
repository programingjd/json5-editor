use gpui_kit::component::{
    Icon, Selectable as _, Sizable as _, Size, checkbox::Checkbox, input::InputState,
    scroll::ScrollableElement as _,
};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, rems,
};
use serde::Serialize;

use crate::{
    archive::SavedRequestsPane,
    buttons::{action_button, disclosure_icon, field_input},
    palette,
    request_date::DateField,
    request_fields::param_field,
};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum MatchMode {
    #[default]
    Contains,
    Exact,
    Regex,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum BodyKind {
    #[default]
    Any,
    Empty,
    Mime,
}

struct TextFilter {
    text: Entity<InputState>,
    mode: MatchMode,
    case_sensitive: bool,
}

impl TextFilter {
    fn new(placeholder: &'static str, window: &mut Window, cx: &mut App) -> Self {
        Self {
            text: input(placeholder, window, cx),
            mode: MatchMode::Contains,
            case_sensitive: false,
        }
    }

    fn query(&self, cx: &App) -> Option<serde_json::Value> {
        let value = self.text.read(cx).value();
        (!value.is_empty()).then(|| {
            serde_json::json!({ "mode": self.mode, "value": value, "case_sensitive": self.case_sensitive })
        })
    }

    fn render(
        &self,
        label: &'static str,
        target: FilterTarget,
        cx: &mut Context<SavedRequestsPane>,
    ) -> Div {
        param_field(false, cx)
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(field_input(&self.text, label)),
            )
            .children(
                [
                    (
                        None,
                        "Match case",
                        include_bytes!("../../../assets/icons/match-case.svg").as_slice(),
                        self.case_sensitive,
                    ),
                    (
                        Some(MatchMode::Exact),
                        "Exact match",
                        include_bytes!("../../../assets/icons/exact-words.svg").as_slice(),
                        self.mode == MatchMode::Exact,
                    ),
                    (
                        Some(MatchMode::Regex),
                        "Regular expression",
                        include_bytes!("../../../assets/icons/regex.svg").as_slice(),
                        self.mode == MatchMode::Regex,
                    ),
                ]
                .into_iter()
                .map(|(mode, label, svg, selected)| {
                    action_button(label, cx)
                        .with_size(Size::Small)
                        .selected(selected)
                        .accessibility_label(label)
                        .tooltip(label)
                        .icon(Icon::default().data(svg))
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            if let Some(search) = pane.search_mut() {
                                search.toggle_match_option(target, mode);
                                cx.notify();
                            }
                        }))
                }),
            )
    }
}

fn input(placeholder: &'static str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
}

#[derive(Clone, Copy)]
enum FilterTarget {
    Name,
    Url,
    Header(usize),
    Body(usize),
}

struct HeaderFilter {
    id: usize,
    name: Entity<InputState>,
    value: TextFilter,
}

struct DateRange {
    from: Entity<DateField>,
    through: Entity<DateField>,
}

#[derive(Clone, Copy)]
enum FilterSection {
    Name,
    Created,
    LastSent,
    Url,
    Headers,
    Body,
}

impl FilterSection {
    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Created => "Creation date",
            Self::LastSent => "Last sent date",
            Self::Url => "URL",
            Self::Headers => "Headers",
            Self::Body => "Body",
        }
    }
}

impl DateRange {
    fn new(section: &'static str, window: &mut Window, cx: &mut App) -> Self {
        Self {
            from: cx.new(|cx| DateField::new(section, "From", window, cx)),
            through: cx.new(|cx| DateField::new(section, "Through", window, cx)),
        }
    }

    fn query(&self, cx: &App) -> serde_json::Value {
        serde_json::json!({
            "from": self.from.read(cx).value(cx).trim(),
            "through": self.through.read(cx).value(cx).trim(),
        })
    }

    fn render(&self) -> Div {
        div()
            .flex()
            .gap_2()
            .child(self.from.clone())
            .child(self.through.clone())
    }
}

#[derive(Clone, Copy, Default)]
struct SectionState {
    enabled: bool,
    expanded: bool,
}

pub(super) struct RequestSearch {
    sources: [bool; 3],
    sections: [SectionState; 6],
    expanded: bool,
    name: TextFilter,
    created: DateRange,
    last_sent: DateRange,
    url: TextFilter,
    include_query: bool,
    path_only: bool,
    headers: Vec<HeaderFilter>,
    body_kind: BodyKind,
    mime: Entity<InputState>,
    body: Vec<(usize, TextFilter)>,
    next_id: usize,
    scroll: ScrollHandle,
}

impl RequestSearch {
    pub(super) fn includes_open_tabs(&self) -> bool {
        self.sources[0]
    }

    pub(super) fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            sources: [true; 3],
            sections: [SectionState::default(); 6],
            expanded: true,
            name: TextFilter::new("Request name", window, cx),
            created: DateRange::new("Creation date", window, cx),
            last_sent: DateRange::new("Last sent date", window, cx),
            url: TextFilter::new("URL or path", window, cx),
            include_query: true,
            path_only: false,
            headers: Vec::new(),
            body_kind: BodyKind::Any,
            mime: input("application/json", window, cx),
            body: Vec::new(),
            next_id: 0,
            scroll: ScrollHandle::new(),
        }
    }

    pub(super) fn query(&self, cx: &App) -> String {
        use FilterSection::*;
        let url = self
            .enabled(Url)
            .then(|| self.url.query(cx))
            .flatten()
            .map(|mut url| {
                url["include_query"] = self.include_query.into();
                url["path_only"] = self.path_only.into();
                url
            });
        let headers: Vec<_> = self
            .headers
            .iter()
            .filter(|_| self.enabled(Headers))
            .filter_map(|header| {
                let name = header.name.read(cx).value();
                (!name.trim().is_empty()).then(|| {
                    serde_json::json!({
                        "name": name, "value": header.value.query(cx),
                    })
                })
            })
            .collect();
        let body: Vec<_> = self
            .body
            .iter()
            .filter(|_| self.enabled(Body))
            .filter_map(|(_, rule)| rule.query(cx))
            .collect();
        serde_json::json!({
            "sources": { "open": self.sources[0], "archive": self.sources[1], "history": self.sources[2] },
            "name": self.enabled(Name).then(|| self.name.query(cx)).flatten(),
            "created": self.enabled(Created).then(|| self.created.query(cx)),
            "last_sent": self.enabled(LastSent).then(|| self.last_sent.query(cx)),
            "url": url,
            "headers": headers,
            "body": { "kind": if self.enabled(Body) { self.body_kind } else { BodyKind::Any }, "mime": self.mime.read(cx).value(), "conditions": body },
        }).to_string()
    }

    fn enabled(&self, section: FilterSection) -> bool {
        self.sections[section as usize].enabled
    }

    pub(super) fn validate_dates(&mut self, window: &mut Window, cx: &mut App) -> bool {
        for (section, range) in [
            (FilterSection::Created, &self.created),
            (FilterSection::LastSent, &self.last_sent),
        ] {
            if !self.enabled(section) {
                continue;
            }
            if let Some(field) = [&range.from, &range.through]
                .into_iter()
                .find(|field| field.read(cx).is_invalid(cx))
            {
                self.expanded = true;
                self.sections[section as usize].expanded = true;
                field.update(cx, |field, cx| field.reveal_validation(window, cx));
                return false;
            }
        }
        true
    }

    pub(super) fn collapse(&mut self) {
        self.expanded = false;
    }

    pub(super) fn is_expanded(&self) -> bool {
        self.expanded
    }

    fn toggle_match_option(&mut self, target: FilterTarget, mode: Option<MatchMode>) {
        if let Some(filter) = match target {
            FilterTarget::Name => Some(&mut self.name),
            FilterTarget::Url => Some(&mut self.url),
            FilterTarget::Header(id) => self
                .headers
                .iter_mut()
                .find(|header| header.id == id)
                .map(|header| &mut header.value),
            FilterTarget::Body(id) => self
                .body
                .iter_mut()
                .find(|(key, _)| *key == id)
                .map(|(_, filter)| filter),
        } {
            match mode {
                Some(mode) if mode != filter.mode => filter.mode = mode,
                Some(_) => filter.mode = MatchMode::Contains,
                None => filter.case_sensitive = !filter.case_sensitive,
            }
        }
    }

    fn add(&mut self, header: bool, window: &mut Window, cx: &mut App) {
        let id = self.next_id;
        self.next_id += 1;
        if header {
            self.headers.push(HeaderFilter {
                id,
                name: input("Header name", window, cx),
                value: TextFilter::new("Any value", window, cx),
            });
        } else {
            self.body
                .push((id, TextFilter::new("Body content", window, cx)));
        }
    }

    fn add_button(header: bool, cx: &mut Context<SavedRequestsPane>) -> impl IntoElement + use<> {
        let (label, icon) = if header {
            (
                "Add header",
                include_bytes!("../../../assets/icons/create-column.svg").as_slice(),
            )
        } else {
            (
                "Add content condition",
                include_bytes!("../../../assets/icons/add-clause.svg").as_slice(),
            )
        };
        action_button(
            if header {
                "add-search-header"
            } else {
                "add-search-body"
            },
            cx,
        )
        .with_size(Size::Small)
        .icon(Icon::default().data(icon))
        .accessibility_label(label)
        .tooltip(label)
        .on_click(cx.listener(move |pane, _, window, cx| {
            if let Some(search) = pane.search_mut() {
                search.add(header, window, cx);
                cx.notify();
            }
        }))
    }

    fn remove_button(
        target: FilterTarget,
        cx: &mut Context<SavedRequestsPane>,
    ) -> impl IntoElement + use<> {
        action_button("remove-search-condition", cx)
            .with_size(Size::Small)
            .icon(Icon::default().data(include_bytes!("../../../assets/icons/delete.svg")))
            .accessibility_label("Remove condition")
            .tooltip("Remove condition")
            .on_click(cx.listener(move |pane, _, _, cx| {
                if let Some(search) = pane.search_mut() {
                    match target {
                        FilterTarget::Header(id) => search.headers.retain(|header| header.id != id),
                        FilterTarget::Body(id) => search.body.retain(|(key, _)| *key != id),
                        _ => return,
                    }
                    cx.notify();
                }
            }))
    }

    pub(super) fn render(
        &self,
        window: &Window,
        cx: &mut Context<SavedRequestsPane>,
    ) -> impl IntoElement + use<> {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .child(
                action_button("toggle-request-search-filters", cx)
                    .with_size(Size::Small)
                    .icon(disclosure_icon(self.expanded))
                    .label("Search")
                    .accessibility_label(if self.expanded {
                        "Collapse search options"
                    } else {
                        "Expand search options"
                    })
                    .on_click(cx.listener(|pane, _, _, cx| {
                        if let Some(search) = pane.search_mut() {
                            search.expanded = !search.expanded;
                            cx.notify();
                        }
                    })),
            )
            .when(self.expanded, |pane| {
                pane.child(
                    div()
                        .relative()
                        .w_full()
                        .child(self.render_options(window, cx))
                        .vertical_scrollbar(&self.scroll),
                )
            })
    }

    fn section(
        &self,
        section: FilterSection,
        cx: &mut Context<SavedRequestsPane>,
        content: impl FnOnce(Div, &mut Context<SavedRequestsPane>) -> Div,
    ) -> Div {
        let index = section as usize;
        let state = self.sections[index];
        let label = format!(
            "{} {}",
            if state.expanded { "Collapse" } else { "Expand" },
            section.label()
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Checkbox::new(("request-search-section", index))
                            .indicator_color(palette::get(cx).foreground)
                            .with_size(Size::Small)
                            .cursor_pointer()
                            .checked(state.enabled)
                            .label(section.label())
                            .on_change(cx.listener(move |pane, checked, _, cx| {
                                if let Some(search) = pane.search_mut() {
                                    let state = &mut search.sections[index];
                                    state.enabled = *checked;
                                    state.expanded |= *checked;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        action_button(("toggle-search-section", index), cx)
                            .with_size(Size::Small)
                            .icon(disclosure_icon(state.expanded))
                            .accessibility_label(label.clone())
                            .tooltip(label)
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                if let Some(search) = pane.search_mut() {
                                    let state = &mut search.sections[index];
                                    state.expanded = !state.expanded;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .when(state.expanded, |section| {
                section.child(content(div().flex().flex_col().gap_2().pl_4().pb_2(), cx))
            })
    }

    fn render_options(
        &self,
        window: &Window,
        cx: &mut Context<SavedRequestsPane>,
    ) -> impl IntoElement + use<> {
        use FilterSection::*;
        let palette = palette::get(cx);
        div()
            .id("request-search-options")
            .flex_none()
            .max_h(window.viewport_size().height * 0.55)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .pr_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(palette.border)
                    .pl_3()
                    .pb_2()
                    .child(div().child("in"))
                    .children(
                        ["Open tabs", "Archive", "History"]
                            .into_iter()
                            .enumerate()
                            .map(|(index, label)| {
                                Checkbox::new(("request-search-source", index))
                                    .indicator_color(palette.foreground)
                                    .with_size(Size::Small)
                                    .cursor_pointer()
                                    .label(label)
                                    .checked(self.sources[index])
                                    .on_click(cx.listener(move |pane, checked, _, cx| {
                                        if let Some(search) = pane.search_mut() {
                                            search.sources[index] = *checked;
                                            cx.notify();
                                        }
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pl_3()
                    .child(self.section(Name, cx, |section, cx| {
                        section.child(div().flex().child(self.name.render(
                            "Request name",
                            FilterTarget::Name,
                            cx,
                        )))
                    }))
                    .children(
                        [(Created, &self.created), (LastSent, &self.last_sent)]
                            .into_iter()
                            .map(|(section, range)| {
                                self.section(section, cx, |section, _| {
                                    section.child(range.render())
                                })
                            }),
                    )
                    .child(self.section(Url, cx, |section, cx| {
                        section
                            .child(div().flex().child(self.url.render(
                                "Request URL",
                                FilterTarget::Url,
                                cx,
                            )))
                            .child(
                                div().flex().flex_wrap().gap_2().children(
                                    [
                                        (true, "Include query", self.include_query),
                                        (false, "Path only", self.path_only),
                                    ]
                                    .into_iter()
                                    .map(
                                        |(query, label, selected)| {
                                            action_button(label, cx)
                                                .with_size(Size::Small)
                                                .label(label)
                                                .selected(selected)
                                                .on_click(cx.listener(move |pane, _, _, cx| {
                                                    if let Some(search) = pane.search_mut() {
                                                        if query {
                                                            search.include_query =
                                                                !search.include_query;
                                                        } else {
                                                            search.path_only = !search.path_only;
                                                        }
                                                        cx.notify();
                                                    }
                                                }))
                                        },
                                    ),
                                ),
                            )
                    }))
                    .child(self.section(Headers, cx, |section, cx| {
                        section
                            .children(self.headers.iter().map(|header| {
                                let target = FilterTarget::Header(header.id);
                                div()
                                    .id(("search-header", header.id))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        param_field(false, cx)
                                            .w(rems(10.))
                                            .child(field_input(&header.name, "Header name")),
                                    )
                                    .child(header.value.render("Header value", target, cx))
                                    .child(Self::remove_button(target, cx))
                            }))
                            .child(
                                div()
                                    .flex()
                                    .justify_start()
                                    .child(Self::add_button(true, cx)),
                            )
                    }))
                    .child(self.section(Body, cx, |section, cx| {
                        section
                            .child(
                                div().flex().flex_wrap().gap_2().children(
                                    [
                                        (BodyKind::Any, "Any"),
                                        (BodyKind::Empty, "Empty"),
                                        (BodyKind::Mime, "MIME type"),
                                    ]
                                    .into_iter()
                                    .map(|(kind, label)| {
                                        action_button(label, cx)
                                            .with_size(Size::Small)
                                            .label(label)
                                            .selected(kind == self.body_kind)
                                            .on_click(cx.listener(move |pane, _, _, cx| {
                                                if let Some(search) = pane.search_mut() {
                                                    search.body_kind = kind;
                                                    cx.notify();
                                                }
                                            }))
                                    }),
                                ),
                            )
                            .when(self.body_kind == BodyKind::Mime, |body| {
                                body.child(
                                    param_field(false, cx)
                                        .child(field_input(&self.mime, "MIME type")),
                                )
                            })
                            .when(self.body_kind != BodyKind::Empty, |body| {
                                body.children(self.body.iter().map(|(id, rule)| {
                                    let target = FilterTarget::Body(*id);
                                    div()
                                        .id(("search-body", *id))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(rule.render("Body content", target, cx))
                                        .child(Self::remove_button(target, cx))
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .justify_start()
                                        .child(Self::add_button(false, cx)),
                                )
                            })
                    })),
            )
    }
}
