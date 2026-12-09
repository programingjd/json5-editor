use std::collections::{HashMap, HashSet};

use gpui_kit::base::{FocusTrapElement as _, StyledExt as _, UnfocusedCursorExt as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use gpui_kit::{
    App, Context, ElementId, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Point, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    WeakEntity, Window, accesskit::Role, div, prelude::FluentBuilder as _, relative, rems,
};

use crate::{
    archive::{ExpandedRequest, RequestDates, RequestList, SavedRequestEntry},
    buttons::{archive_icon, disclosure_icon, modal_overlay},
    client::Workspace,
    palette,
    request_tags::{
        RequestTag, TagCatalog, clickable_tag_chip_badge, default_tag_color_hex, tag_chip_badge,
    },
};

const CLOSE_ICON: &[u8] = include_bytes!("../../../assets/icons/close.svg");
const IMPORT_ICON: &[u8] = include_bytes!("../../../assets/icons/import.svg");
const LOCAL_CHANGES_ICON: &[u8] = include_bytes!("../../../assets/icons/local-changes.svg");

pub(super) struct OpenTabRecord {
    pub(super) id: u32,
    pub(super) archive_id: Option<SharedString>,
    pub(super) name: SharedString,
    pub(super) method: SharedString,
    pub(super) url: SharedString,
    pub(super) color: Hsla,
    pub(super) tags: Vec<RequestTag>,
    pub(super) dates: RequestDates,
}

#[derive(Clone)]
pub(super) struct TagRequestItem {
    key: SharedString,
    name: SharedString,
    method: SharedString,
    url: SharedString,
    tags: Vec<RequestTag>,
    dates: RequestDates,
    open_tab: Option<(u32, Hsla)>,
    archive_id: Option<SharedString>,
    history_id: Option<SharedString>,
    revision: Option<SharedString>,
    preview_source: (RequestList, SharedString),
}

pub(super) struct TagGroup {
    key: SharedString,
    tag: RequestTag,
    opened_count: usize,
    archived_count: usize,
    total_count: usize,
    items: Vec<TagRequestItem>,
}

fn tag_key(name: &str) -> SharedString {
    name.trim().to_ascii_lowercase().into()
}

fn has_tag(tags: &[RequestTag], target_key: &str) -> bool {
    tags.iter()
        .any(|tag| tag.name.trim().eq_ignore_ascii_case(target_key))
}

fn register_tag_bucket(buckets: &mut HashMap<String, RequestTag>, tag: &RequestTag) {
    let trimmed = tag.name.trim();
    if trimmed.is_empty() {
        return;
    }
    let fallback_slot = buckets.len();
    let key = trimmed.to_ascii_lowercase();
    buckets.entry(key).or_insert_with(|| RequestTag {
        name: trimmed.to_owned().into(),
        color: if tag.color.trim().is_empty() {
            default_tag_color_hex(fallback_slot)
        } else {
            tag.color.clone()
        },
    });
}

/// Groups requests across open tabs, archive, and closed history by tag with open/archive counts.
pub(super) fn build_tag_groups(
    catalog_tags: &[RequestTag],
    open_tabs: &[OpenTabRecord],
    archived: &[SavedRequestEntry],
    closed_history: &[SavedRequestEntry],
    filter_tag: Option<&str>,
) -> Vec<TagGroup> {
    let mut buckets: HashMap<String, RequestTag> = HashMap::new();
    for tag in catalog_tags {
        register_tag_bucket(&mut buckets, tag);
    }
    for tab in open_tabs {
        for tag in &tab.tags {
            register_tag_bucket(&mut buckets, tag);
        }
    }
    for entry in archived {
        for tag in entry.tags() {
            register_tag_bucket(&mut buckets, tag);
        }
    }
    for entry in closed_history {
        for tag in entry.tags() {
            register_tag_bucket(&mut buckets, tag);
        }
    }

    let selected_tags: Vec<(String, RequestTag)> = if let Some(filter) = filter_tag {
        let trimmed = filter.trim();
        let key = trimmed.to_ascii_lowercase();
        let tag = buckets.remove(&key).unwrap_or_else(|| RequestTag {
            name: trimmed.to_owned().into(),
            color: default_tag_color_hex(0),
        });
        vec![(key, tag)]
    } else {
        let mut all: Vec<(String, RequestTag)> = buckets.into_iter().collect();
        all.sort_by(|(a_key, a_tag), (b_key, b_tag)| {
            a_key.cmp(b_key).then_with(|| a_tag.name.cmp(&b_tag.name))
        });
        all
    };

    let archive_by_id: HashMap<&str, &SavedRequestEntry> = archived
        .iter()
        .map(|entry| (entry.id(), entry))
        .collect();

    selected_tags
        .into_iter()
        .filter_map(|(key, tag)| {
            let mut items: Vec<TagRequestItem> = Vec::new();
            let mut covered_archive_ids: HashSet<SharedString> = HashSet::new();
            let mut archived_ids: HashSet<SharedString> = HashSet::new();

            for tab in open_tabs {
                if !has_tag(&tab.tags, &key) {
                    continue;
                }
                let linked_archive = tab
                    .archive_id
                    .as_ref()
                    .filter(|aid| {
                        archive_by_id
                            .get(aid.as_ref())
                            .is_some_and(|entry| has_tag(entry.tags(), &key))
                    })
                    .cloned();
                if let Some(ref aid) = linked_archive {
                    covered_archive_ids.insert(aid.clone());
                }
                let linked_revision = linked_archive.as_ref().and_then(|aid| {
                    archive_by_id
                        .get(aid.as_ref())
                        .map(|entry| SharedString::from(entry.revision().unwrap_or("")))
                });
                items.push(TagRequestItem {
                    key: format!("open:{}", tab.id).into(),
                    name: tab.name.clone(),
                    method: tab.method.clone(),
                    url: tab.url.clone(),
                    tags: tab.tags.clone(),
                    dates: tab.dates,
                    open_tab: Some((tab.id, tab.color)),
                    archive_id: linked_archive,
                    history_id: None,
                    revision: linked_revision,
                    preview_source: (RequestList::History, tab.id.to_string().into()),
                });
            }

            for entry in archived {
                if !has_tag(entry.tags(), &key) {
                    continue;
                }
                let aid: SharedString = entry.id().to_owned().into();
                archived_ids.insert(aid.clone());
                if covered_archive_ids.contains(&aid) {
                    continue;
                }
                items.push(TagRequestItem {
                    key: format!("archive:{aid}").into(),
                    name: entry
                        .name()
                        .cloned()
                        .unwrap_or_else(|| SharedString::from("Request")),
                    method: entry.method().to_owned().into(),
                    url: entry.url().to_owned().into(),
                    tags: entry.tags().to_vec(),
                    dates: entry.dates(),
                    open_tab: None,
                    archive_id: Some(aid.clone()),
                    history_id: None,
                    revision: Some(SharedString::from(entry.revision().unwrap_or(""))),
                    preview_source: (RequestList::Archive, aid),
                });
            }

            for entry in closed_history {
                if !has_tag(entry.tags(), &key) {
                    continue;
                }
                if entry
                    .archive_id()
                    .is_some_and(|aid| archived_ids.contains(aid))
                {
                    continue;
                }
                let hid: SharedString = entry.id().to_owned().into();
                items.push(TagRequestItem {
                    key: format!("history:{hid}").into(),
                    name: entry
                        .name()
                        .cloned()
                        .unwrap_or_else(|| SharedString::from("Request")),
                    method: entry.method().to_owned().into(),
                    url: entry.url().to_owned().into(),
                    tags: entry.tags().to_vec(),
                    dates: entry.dates(),
                    open_tab: None,
                    archive_id: None,
                    history_id: Some(hid.clone()),
                    revision: Some(SharedString::from(entry.revision().unwrap_or(""))),
                    preview_source: (RequestList::History, hid),
                });
            }

            let opened_count = items.iter().filter(|item| item.open_tab.is_some()).count();
            let archived_count = archived_ids.len();
            let total_count = items.len();
            (total_count > 0).then_some(TagGroup {
                key: key.into(),
                tag,
                opened_count,
                archived_count,
                total_count,
                items,
            })
        })
        .collect()
}

pub(super) struct TagsView {
    workspace: WeakEntity<Workspace>,
    tag_catalog: Entity<TagCatalog>,
    filter_tag: Option<SharedString>,
    groups: Vec<TagGroup>,
    expanded_tags: HashSet<SharedString>,
    expanded_previews: HashMap<SharedString, Result<ExpandedRequest, SharedString>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    restoring: bool,
    error: Option<SharedString>,
    _tag_catalog_subscription: Subscription,
}

struct TagPreviewTarget {
    list: RequestList,
    source_id: SharedString,
    open_tab: Option<u32>,
    revision: Option<SharedString>,
}

impl TagsView {
    pub(super) fn new(
        workspace: WeakEntity<Workspace>,
        tag_catalog: Entity<TagCatalog>,
        filter_tag: Option<SharedString>,
        groups: Result<Vec<TagGroup>, String>,
        restoring: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let (groups, error) = match groups {
            Ok(groups) => (groups, None),
            Err(error) => (Vec::new(), Some(error.into())),
        };
        let mut expanded_tags = HashSet::new();
        if let Some(tag) = &filter_tag {
            let key = tag_key(tag);
            if groups.iter().any(|group| group.key == key) {
                expanded_tags.insert(key);
            } else if let Some(first) = groups.first() {
                expanded_tags.insert(first.key.clone());
            }
        }
        let tag_catalog_subscription = cx.observe(&tag_catalog, |_, _, cx| cx.notify());
        Self {
            workspace,
            tag_catalog,
            filter_tag,
            groups,
            expanded_tags,
            expanded_previews: HashMap::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            restoring,
            error,
            _tag_catalog_subscription: tag_catalog_subscription,
        }
    }

    pub(super) fn filter_tag(&self) -> Option<&str> {
        self.filter_tag.as_deref()
    }

    pub(super) fn reload(&mut self, groups: Result<Vec<TagGroup>, String>, cx: &mut Context<Self>) {
        match groups {
            Ok(groups) => {
                self.expanded_tags
                    .retain(|key| groups.iter().any(|group| group.key == *key));
                self.expanded_previews.clear();
                self.groups = groups;
                self.error = None;
            }
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    pub(super) fn set_restore_status(
        &mut self,
        restoring: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.restoring = restoring;
        self.error = error.map(Into::into);
        cx.notify();
    }

    fn show_tag(
        &mut self,
        tag_name: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .filter_tag
            .as_deref()
            .zip(tag_name.as_deref())
            .is_some_and(|(cur, next)| cur.trim().eq_ignore_ascii_case(next.trim()))
        {
            return;
        }
        let loaded = self
            .workspace
            .update(cx, |workspace, cx| {
                workspace.load_and_prune_tag_groups(tag_name.as_deref(), cx)
            })
            .map_err(|error| error.to_string())
            .and_then(|result| result);
        self.filter_tag = tag_name.clone();
        self.expanded_tags.clear();
        self.expanded_previews.clear();
        self.scroll.set_offset(Point::default());
        match loaded {
            Ok(groups) => {
                if let Some(tag) = &tag_name {
                    let key = tag_key(tag);
                    if groups.iter().any(|group| group.key == key) {
                        self.expanded_tags.insert(key);
                    }
                }
                self.groups = groups;
                self.error = None;
            }
            Err(error) => {
                self.groups.clear();
                self.error = Some(error.into());
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn toggle_tag(&mut self, key: &SharedString, cx: &mut Context<Self>) {
        if !self.expanded_tags.remove(key) {
            self.expanded_tags.insert(key.clone());
        }
        cx.notify();
    }

    fn toggle_preview(
        &mut self,
        preview_key: &SharedString,
        target: &TagPreviewTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.expanded_previews.remove(preview_key).is_none() {
            let preview = self
                .workspace
                .read_with(cx, |workspace, cx| {
                    workspace.preview_saved_request(
                        target.list,
                        target.source_id.as_ref(),
                        target.open_tab,
                        target.revision.as_deref(),
                        None,
                        cx,
                    )
                })
                .map_err(|error| error.to_string())
                .and_then(|result| result)
                .map(|preview| ExpandedRequest::new(preview, window, cx))
                .map_err(SharedString::from);
            self.expanded_previews.insert(preview_key.clone(), preview);
        }
        cx.notify();
    }

    fn focus_tab(&mut self, tab_id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .workspace
            .update(cx, |workspace, cx| workspace.focus_tag_tab(tab_id, window, cx));
    }

    fn restore(
        &mut self,
        list: RequestList,
        id: &str,
        expected_revision: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.workspace.update(cx, |workspace, cx| {
            workspace.restore_saved_request(list, id, None, expected_revision, window, cx)
        }) {
            Ok(Ok(started)) => self.set_restore_status(started, None, cx),
            Ok(Err(error)) => self.set_restore_status(false, Some(error), cx),
            Err(error) => self.set_restore_status(false, Some(error.to_string()), cx),
        }
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .workspace
            .update(cx, |workspace, cx| workspace.close_tags_view(window, cx));
    }

    fn item_row(
        &self,
        section_key: &SharedString,
        item: &TagRequestItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let preview_key: SharedString = format!("tags-item-{section_key}-{}", item.key).into();
        let preview_toggle_key = preview_key.clone();
        let preview = self.expanded_previews.get(&preview_key);
        let expanded = preview.is_some();
        let (preview_list, preview_id) = item.preview_source.clone();
        let preview_open_tab = (preview_list == RequestList::History)
            .then(|| item.open_tab.map(|(tab_id, _)| tab_id))
            .flatten();
        let preview_target = TagPreviewTarget {
            list: preview_list,
            source_id: preview_id,
            open_tab: preview_open_tab,
            revision: if preview_open_tab.is_some() {
                None
            } else {
                item.revision.clone()
            },
        };
        let mono_font = cx.theme().mono_font_family.clone();
        let foreground = palette::get(cx).foreground;
        let muted = cx.theme().muted_foreground;
        let ghost_button = ButtonCustomVariant::new(cx)
            .hover(palette::get(cx).hover)
            .active(palette::get(cx).active);

        let resolved_tags: Vec<(SharedString, SharedString)> = {
            let catalog = self.tag_catalog.read(cx);
            item.tags
                .iter()
                .map(|tag| {
                    let color = catalog
                        .color_for(&tag.name)
                        .unwrap_or_else(|| tag.color.clone());
                    (tag.name.clone(), color)
                })
                .collect()
        };

        let item_revision = item.revision.clone();
        let (action_label, action_disabled) = if let Some(archive_id) = item.archive_id.clone() {
            let label = if item.open_tab.is_some() {
                "Import archived copy"
            } else {
                "Import request"
            };
            (
                label,
                (
                    Some((RequestList::Archive, archive_id, item_revision)),
                    None,
                ),
            )
        } else if let Some((tab_id, _)) = item.open_tab {
            ("Switch to open tab", (None, Some(tab_id)))
        } else if let Some(history_id) = item.history_id.clone() {
            (
                "Import request",
                (
                    Some((RequestList::History, history_id, item_revision)),
                    None,
                ),
            )
        } else {
            ("Import request", (None, None))
        };

        div()
            .id(ElementId::Name(preview_key.clone()))
            .role(Role::ListItem)
            .aria_expanded(expanded)
            .flex()
            .flex_col()
            .gap_1p5()
            .py_2()
            .pl_6()
            .border_t_1()
            .border_color(palette::get(cx).border.opacity(0.6))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("toggle-tag-item-preview")
                            .custom(ghost_button.clone())
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .accessibility_label(if expanded {
                                "Collapse request"
                            } else {
                                "Expand request"
                            })
                            .flex_1()
                            .min_w_0()
                            .px_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .w_full()
                                    .min_w_0()
                                    .child(disclosure_icon(expanded).with_size(Size::XSmall))
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_family(mono_font.clone())
                                            .child(item.method.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(mono_font)
                                            .child(if item.url.is_empty() {
                                                "Untitled request".into()
                                            } else {
                                                item.url.clone()
                                            }),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_preview(
                                    &preview_toggle_key,
                                    &preview_target,
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .child(div().flex_none().size_6().when(
                        item.archive_id.is_some(),
                        |slot| {
                            slot.flex().items_center().justify_center().child(
                                div()
                                    .id("tag-item-archive-indicator")
                                    .size_6()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("In archive").build(window, cx)
                                    })
                                    .child(archive_icon(rems(0.875), foreground))
                                    .track_unfocused_cursor(),
                            )
                        },
                    ))
                    .child(div().flex_none().size_6().when_some(
                        item.open_tab,
                        |slot, (tab_id, color)| {
                            slot.child(
                                Button::new("tag-item-open-indicator")
                                    .custom(ghost_button.clone())
                                    .cursor_pointer()
                                    .with_size(Size::Small)
                                    .size_6()
                                    .p_0()
                                    .accessibility_label("Switch to open tab")
                                    .tooltip("Switch to open tab")
                                    .child(
                                        Icon::default()
                                            .data(LOCAL_CHANGES_ICON)
                                            .with_size(Size::Large)
                                            .text_color(color),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.focus_tab(tab_id, window, cx)
                                    })),
                            )
                        },
                    ))
                    .child(
                        Button::new("tag-item-action")
                            .custom(ghost_button)
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .accessibility_label(action_label)
                            .tooltip(action_label)
                            .icon(Icon::default().data(IMPORT_ICON))
                            .disabled(
                                self.restoring
                                    || (action_disabled.0.is_none() && action_disabled.1.is_none()),
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| match &action_disabled {
                                    (Some((list, id, revision)), _) => {
                                        this.restore(*list, id, revision.as_deref(), window, cx)
                                    }
                                    (None, Some(tab_id)) => this.focus_tab(*tab_id, window, cx),
                                    (None, None) => {}
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .pl_6()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(foreground)
                                    .child(item.name.clone()),
                            )
                            .when(!resolved_tags.is_empty(), |line| {
                                line.child(
                                    div()
                                        .flex_none()
                                        .max_w(relative(0.6))
                                        .flex()
                                        .flex_wrap()
                                        .justify_end()
                                        .items_center()
                                        .gap_1()
                                        .children(resolved_tags.into_iter().enumerate().map(
                                            |(idx, (name, color))| {
                                                let tag_name = name.clone();
                                                clickable_tag_chip_badge(
                                                    ElementId::Name(SharedString::from(format!(
                                                        "tags-item-tag-{section_key}-{}-{idx}",
                                                        item.key
                                                    ))),
                                                    name,
                                                    &color,
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.show_tag(
                                                            Some(tag_name.clone()),
                                                            window,
                                                            cx,
                                                        )
                                                    }),
                                                    cx,
                                                )
                                            },
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(item.dates.label()),
                    ),
            )
            .when_some(preview, |row, preview| match preview {
                Ok(view) => row.child(view.render(cx)),
                Err(error) => row.child(
                    div()
                        .pl_7()
                        .text_color(cx.theme().danger)
                        .child(error.clone()),
                ),
            })
    }

    fn tag_section(&self, group: &TagGroup, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let key = group.key.clone();
        let toggle_key = key.clone();
        let expanded = self.expanded_tags.contains(&key);
        let live_tag = {
            let catalog = self.tag_catalog.read(cx);
            RequestTag {
                name: group.tag.name.clone(),
                color: catalog
                    .color_for(&group.tag.name)
                    .unwrap_or_else(|| group.tag.color.clone()),
            }
        };
        let stats = format!(
            "{} opened, {} archived, {} total",
            group.opened_count, group.archived_count, group.total_count
        );
        let ghost_button = ButtonCustomVariant::new(cx)
            .hover(palette::get(cx).hover)
            .active(palette::get(cx).active);
        let muted = cx.theme().muted_foreground;

        div()
            .id(ElementId::Name(SharedString::from(format!(
                "tags-group-{key}"
            ))))
            .role(Role::ListItem)
            .aria_expanded(expanded)
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(palette::get(cx).border)
            .child(
                Button::new(ElementId::Name(SharedString::from(format!(
                    "tags-group-toggle-{key}"
                ))))
                .custom(ghost_button)
                .cursor_pointer()
                .with_size(Size::Small)
                .h_auto()
                .w_full()
                .min_w_0()
                .px_2()
                .py_1p5()
                .accessibility_label(format!(
                    "{} {}, {stats}",
                    if expanded { "Collapse" } else { "Expand" },
                    live_tag.name
                ))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(disclosure_icon(expanded).with_size(Size::XSmall))
                                .child(tag_chip_badge(&live_tag, None)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child(stats),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_tag(&toggle_key, cx))),
            )
            .when(expanded, |section| {
                section.when(group.items.is_empty(), |section| {
                    section.child(
                        div()
                            .pl_7()
                            .py_2()
                            .text_xs()
                            .text_color(muted)
                            .child("No requests with this tag."),
                    )
                })
                .children(
                    group
                        .items
                        .iter()
                        .map(|item| self.item_row(&key, item, cx)),
                )
            })
    }
}

impl Focusable for TagsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TagsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let palette = palette::get(cx);
        let muted = cx.theme().muted_foreground;
        let ghost_button = ButtonCustomVariant::new(cx)
            .hover(palette.hover)
            .active(palette.active);
        let pane = div()
            .id("tags-view")
            .role(Role::Dialog)
            .aria_label("Tags")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.close(window, cx);
                }
            }))
            .flex()
            .flex_col()
            .gap_3()
            .w(rems(42.))
            .max_w(viewport.width * 0.9)
            .max_h(viewport.height * 0.85)
            .min_h_0()
            .p_4()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(palette.background)
            .text_color(palette.foreground)
            .text_sm()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(if self.filter_tag.is_some() {
                        Button::new("tags-view-all-tags")
                            .custom(ghost_button.clone())
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .border_1()
                            .border_color(cx.theme().border)
                            .label("All tags")
                            .accessibility_label("Show all tags")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_tag(None, window, cx)
                            }))
                            .into_any_element()
                    } else {
                        div().font_semibold().child("Tags").into_any_element()
                    })
                    .child(
                        Button::new("close-tags-view")
                            .custom(ghost_button)
                            .cursor_pointer()
                            .with_size(Size::Small)
                            .accessibility_label("Close tags view")
                            .icon(Icon::default().data(CLOSE_ICON))
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    ),
            )
            .when_some(self.error.clone(), |pane, error| {
                pane.child(div().text_color(cx.theme().danger).child(error))
            })
            .when(self.restoring, |pane| {
                pane.child(div().text_color(muted).child("Restoring request…"))
            })
            .when(self.groups.is_empty() && self.error.is_none(), |pane| {
                pane.child(div().text_color(muted).child(if self.filter_tag.is_some() {
                    "No requests with this tag."
                } else {
                    "No tags yet."
                }))
            })
            .when(!self.groups.is_empty(), |pane| {
                pane.child(
                    div()
                        .relative()
                        .min_h_0()
                        .child(
                            div()
                                .id("tags-view-list")
                                .role(Role::List)
                                .min_h_0()
                                .max_h(viewport.height * 0.65)
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .pr_3()
                                .children(self.groups.iter().map(|group| self.tag_section(group, cx))),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
            })
            .focus_trap("tags-view-focus-trap", &self.focus);
        modal_overlay("tags-view-backdrop", pane, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Hsla, SharedString};

    use super::{OpenTabRecord, build_tag_groups};
    use crate::archive::{RequestDates, SavedRequestEntry};
    use crate::request_tags::RequestTag;

    fn tag(name: &str, color: &str) -> RequestTag {
        RequestTag {
            name: SharedString::from(name.to_owned()),
            color: SharedString::from(color.to_owned()),
        }
    }

    #[test]
    fn groups_tags_with_open_archive_total_counts_and_deduplicates_linked_entries() {
        let catalog = vec![
            tag("Auth", "#3B82F6"),
            tag("Billing", "#10B981"),
            tag("Unused", "#F59E0B"),
        ];
        let open_tabs = vec![
            OpenTabRecord {
                id: 0,
                archive_id: None,
                name: "Open only".into(),
                method: "GET".into(),
                url: "https://example.com/open".into(),
                color: Hsla::default(),
                tags: vec![tag("Auth", "#3B82F6")],
                dates: RequestDates::default(),
            },
            OpenTabRecord {
                id: 1,
                archive_id: Some("arch-1".into()),
                name: "Open and archived".into(),
                method: "POST".into(),
                url: "https://example.com/both".into(),
                color: Hsla::default(),
                tags: vec![tag("auth", "#3B82F6"), tag("Billing", "#10B981")],
                dates: RequestDates::default(),
            },
        ];
        let archived: Vec<SavedRequestEntry> = serde_json::from_str(
            r##"[
                {
                    "id": "arch-1",
                    "method": "POST",
                    "url": "https://example.com/both",
                    "name": "Open and archived",
                    "tags": [{"name": "Auth", "color": "#3B82F6"}]
                },
                {
                    "id": "arch-2",
                    "method": "DELETE",
                    "url": "https://example.com/arch",
                    "name": "Archived only",
                    "tags": [{"name": "Auth", "color": "#3B82F6"}]
                }
            ]"##,
        )
        .unwrap();
        let closed_history: Vec<SavedRequestEntry> = serde_json::from_str(
            r##"[
                {
                    "id": "9",
                    "method": "POST",
                    "url": "https://example.com/both",
                    "name": "Closed duplicate of arch-1",
                    "archive_id": "arch-1",
                    "tags": [{"name": "Auth", "color": "#3B82F6"}]
                },
                {
                    "id": "10",
                    "method": "PUT",
                    "url": "https://example.com/history",
                    "name": "Closed only",
                    "tags": [{"name": "Auth", "color": "#3B82F6"}]
                }
            ]"##,
        )
        .unwrap();

        let groups = build_tag_groups(&catalog, &open_tabs, &archived, &closed_history, None);
        assert_eq!(groups.len(), 2);

        let auth = &groups[0];
        assert_eq!(auth.tag.name, "Auth");
        assert_eq!(auth.opened_count, 2);
        assert_eq!(auth.archived_count, 2);
        assert_eq!(auth.total_count, 4);
        assert!(auth.items[1].open_tab.is_some());
        assert_eq!(auth.items[1].archive_id.as_deref(), Some("arch-1"));
        assert!(auth.items[2].open_tab.is_none());
        assert_eq!(auth.items[2].archive_id.as_deref(), Some("arch-2"));
        assert_eq!(auth.items[3].history_id.as_deref(), Some("10"));

        let billing = &groups[1];
        assert_eq!(billing.tag.name, "Billing");
        assert_eq!(billing.opened_count, 1);
        assert_eq!(billing.archived_count, 0);
        assert_eq!(billing.total_count, 1);
        assert_eq!(billing.items[0].archive_id, None);

        assert!(
            build_tag_groups(&catalog, &open_tabs, &archived, &closed_history, Some("unused"))
                .is_empty()
        );

        let filtered =
            build_tag_groups(&catalog, &open_tabs, &archived, &closed_history, Some("billing"));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].tag.name, "Billing");
        assert_eq!(filtered[0].total_count, 1);
    }
}
