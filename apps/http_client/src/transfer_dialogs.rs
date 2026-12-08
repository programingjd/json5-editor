use gpui_kit::base::{FocusTrapElement as _, StyledExt as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, Size,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    checkbox::Checkbox,
    scroll::ScrollableElement as _,
};
use gpui_kit::{
    App, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Point, Render, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, accesskit::Role, div,
    prelude::FluentBuilder as _, px, rems,
};
use serde::Deserialize;

use crate::{
    buttons::{busy_spinner, modal_overlay, modal_overlay_with_priority},
    client::Workspace,
    palette,
    request_tags::RequestTag,
};

const CLOSE_ICON: &[u8] = include_bytes!("../../../assets/icons/close.svg");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ImportMode {
    #[default]
    Add,
    Replace,
}

impl ImportMode {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Replace => "replace",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub(super) struct ImportSummary {
    pub(super) file_name: SharedString,
    #[serde(default)]
    pub(super) history_count: Option<usize>,
    #[serde(default)]
    pub(super) replace_history_count: Option<usize>,
    #[serde(default)]
    pub(super) archive_count: Option<usize>,
    #[serde(default)]
    pub(super) replace_archive_count: Option<usize>,
    #[serde(default)]
    pub(super) add_evicted_history_count: usize,
    #[serde(default)]
    pub(super) error: Option<SharedString>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub(super) struct ImportResult {
    pub(super) mode: ImportMode,
    #[serde(default)]
    pub(super) has_history: bool,
    #[serde(default)]
    pub(super) has_archive: bool,
    #[serde(default)]
    pub(super) added_history: usize,
    #[serde(default)]
    pub(super) skipped_history: usize,
    #[serde(default)]
    pub(super) pruned_history: usize,
    #[serde(default)]
    pub(super) evicted_history: usize,
    #[serde(default)]
    pub(super) dropped_history: usize,
    #[serde(default)]
    pub(super) added_archive: usize,
    #[serde(default)]
    pub(super) skipped_archive: usize,
    #[serde(default)]
    pub(super) imported_tags: Vec<RequestTag>,
    #[serde(default)]
    pub(super) updated_replace_history_count: Option<usize>,
    #[serde(default)]
    pub(super) updated_replace_archive_count: Option<usize>,
    #[serde(default)]
    pub(super) updated_add_evicted_history_count: Option<usize>,
    #[serde(default)]
    pub(super) error: Option<SharedString>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImportCounts {
    history: Option<usize>,
    replace_history: Option<usize>,
    archive: Option<usize>,
    replace_archive: Option<usize>,
    add_evicted_history: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransferActivity {
    Import,
    Export,
    Transfer,
}

impl TransferActivity {
    pub(super) fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "import" => Some(Self::Import),
            "export" => Some(Self::Export),
            "transfer" => Some(Self::Transfer),
            _ => None,
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Import => "Import in progress",
            Self::Export => "Export in progress",
            Self::Transfer => "Import or export in progress",
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Import => {
                "Another tab is importing requests. Wait for it to finish before continuing."
            }
            Self::Export => {
                "Another tab is exporting requests. Wait for it to finish before continuing."
            }
            Self::Transfer => {
                "Another tab is importing or exporting requests. Wait for it to finish before continuing."
            }
        }
    }
}

pub(super) struct TransferBusyOverlay {
    activity: TransferActivity,
    focus: FocusHandle,
}

impl TransferBusyOverlay {
    pub(super) fn new(activity: TransferActivity, cx: &mut Context<Self>) -> Self {
        Self {
            activity,
            focus: cx.focus_handle(),
        }
    }

    pub(super) fn set_activity(&mut self, activity: TransferActivity, cx: &mut Context<Self>) {
        if self.activity != activity {
            self.activity = activity;
            cx.notify();
        }
    }
}

impl Focusable for TransferBusyOverlay {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TransferBusyOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette::get(cx);
        let title = self.activity.title();
        let dialog = dialog_surface(
            "transfer-busy-dialog",
            Role::AlertDialog,
            title,
            24.,
            window,
            cx,
        )
        .track_focus(&self.focus)
        .on_key_down(|_, _, cx| cx.stop_propagation())
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(busy_spinner(
                    "transfer-busy-spinner",
                    px(16.),
                    palette.foreground,
                    cx,
                ))
                .child(div().font_semibold().child(title)),
        )
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(self.activity.description()),
        )
        .focus_trap("transfer-busy-focus-trap", &self.focus);
        modal_overlay_with_priority("transfer-busy-backdrop", 3, dialog, window, cx)
    }
}

#[derive(Clone)]
pub(super) enum TransferDialog {
    Export(Entity<ExportDialog>),
    Import(Entity<ImportDialog>),
}

fn count_label(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

fn item_count_label(count: usize) -> String {
    count_label(count, "item")
}

fn import_contents_summary(
    file_name: &str,
    history_count: Option<usize>,
    archive_count: Option<usize>,
) -> String {
    let contents = match (history_count, archive_count) {
        (Some(history), Some(archive)) => format!(
            "{} in history and {} in archive",
            item_count_label(history),
            item_count_label(archive)
        ),
        (Some(history), None) => format!("{} in history", item_count_label(history)),
        (None, Some(archive)) => format!("{} in archive", item_count_label(archive)),
        (None, None) => "no importable collections".to_owned(),
    };
    format!("“{file_name}” contains {contents}.")
}

fn import_scope_hint(has_history: bool, has_archive: bool, add_evicted_history: usize) -> String {
    let target = match (has_history, has_archive) {
        (true, true) => "history and archived items",
        (true, false) => "history",
        (false, true) => "archived items",
        (false, false) => return "Choose whether to add to existing items or replace them.".into(),
    };
    let add = if add_evicted_history > 0 && has_history {
        "Add skips matching IDs."
    } else {
        "Add keeps existing items and skips matching IDs."
    };
    format!("{add} Replace overwrites existing {target} after confirmation.")
}

fn add_eviction_warning(add_evicted_history: usize) -> Option<String> {
    (add_evicted_history > 0).then(|| {
        format!(
            "Adding this file will remove {} from existing saved history due to current history retention limits.",
            item_count_label(add_evicted_history)
        )
    })
}

fn replace_confirmation_title(
    history_count: Option<usize>,
    archive_count: Option<usize>,
) -> &'static str {
    match (history_count, archive_count) {
        (Some(_), Some(_)) => "Replace existing history and archive?",
        (Some(_), None) => "Replace existing history?",
        (None, Some(_)) => "Replace existing archive?",
        (None, None) => "Replace existing items?",
    }
}

fn effective_replace_count(
    file_count: Option<usize>,
    effective_count: Option<usize>,
) -> Option<usize> {
    file_count.map(|count| effective_count.unwrap_or(count).min(count))
}

fn replace_history_phrase(
    history_count: Option<usize>,
    replace_history_count: Option<usize>,
) -> Option<String> {
    let file_count = history_count?;
    if file_count == 0 {
        return Some("permanently clear all saved history (the file list is empty)".to_owned());
    }
    let kept = effective_replace_count(history_count, replace_history_count).unwrap_or(file_count);
    let file_items = item_count_label(file_count);
    Some(if kept == 0 {
        format!(
            "permanently clear all saved history (0 of {file_items} in the file will be retained under current history retention limits, open tabs, or duplicate IDs)"
        )
    } else if kept < file_count {
        let omitted = file_count - kept;
        format!(
            "replace all saved history with {kept} of {file_items} in the file ({omitted} omitted by current history retention limits, open tabs, or duplicate IDs)"
        )
    } else {
        format!("replace all saved history with {file_items}")
    })
}

fn replace_archive_phrase(
    archive_count: Option<usize>,
    replace_archive_count: Option<usize>,
) -> Option<String> {
    let file_count = archive_count?;
    if file_count == 0 {
        return Some("permanently clear all archived requests (the file list is empty)".to_owned());
    }
    let kept = effective_replace_count(archive_count, replace_archive_count).unwrap_or(file_count);
    let file_items = item_count_label(file_count);
    Some(if kept == 0 {
        "permanently clear all archived requests".to_owned()
    } else if kept < file_count {
        format!(
            "replace all archived requests with {kept} of {file_items} in the file ({} omitted)",
            count_label(file_count - kept, "duplicate")
        )
    } else {
        format!("replace all archived requests with {file_items}")
    })
}

fn replace_confirmation_copy(file_name: &str, counts: ImportCounts) -> String {
    let action = match (
        replace_history_phrase(counts.history, counts.replace_history),
        replace_archive_phrase(counts.archive, counts.replace_archive),
    ) {
        (Some(history), Some(archive)) => format!("{history} and {archive}"),
        (Some(history), None) => history,
        (None, Some(archive)) => archive,
        (None, None) => "replace existing items".to_owned(),
    };
    format!(
        "Importing “{file_name}” in replace mode will {action}. Open tabs stay open. This cannot be undone."
    )
}

fn replace_confirm_button_label(counts: ImportCounts, applying: bool) -> &'static str {
    if applying {
        return "Replacing…";
    }
    let effective_history = effective_replace_count(counts.history, counts.replace_history);
    let effective_archive = effective_replace_count(counts.archive, counts.replace_archive);
    let all_empty = matches!(
        (effective_history, effective_archive),
        (Some(0), Some(0)) | (Some(0), None) | (None, Some(0))
    );
    if all_empty {
        "Clear existing"
    } else {
        "Replace existing"
    }
}

fn section_result_line(label: &str, mode: ImportMode, added: usize, skipped: usize) -> String {
    let verb = match mode {
        ImportMode::Add => "added",
        ImportMode::Replace => "replaced with",
    };
    let added = item_count_label(added);
    if skipped > 0 {
        format!(
            "{label}: {verb} {added}, skipped {}.",
            count_label(skipped, "duplicate")
        )
    } else {
        format!("{label}: {verb} {added}.")
    }
}

fn import_completion_lines(result: &ImportResult) -> (Vec<String>, Option<String>) {
    let sections = [
        (
            result.has_history,
            "History",
            result.added_history,
            result.skipped_history,
        ),
        (
            result.has_archive,
            "Archive",
            result.added_archive,
            result.skipped_archive,
        ),
    ];
    let lines = sections
        .into_iter()
        .filter(|(included, ..)| *included)
        .map(|(_, label, added, skipped)| section_result_line(label, result.mode, added, skipped))
        .collect();
    let notes: Vec<String> = [
        (
            result.evicted_history,
            "removed from existing history by current history retention limits",
        ),
        (
            result.pruned_history,
            "omitted by current history retention limits",
        ),
        (
            result.dropped_history,
            "dropped because browser storage is full",
        ),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, reason)| format!("{} {reason}", item_count_label(count)))
    .collect();
    let note = (!notes.is_empty()).then(|| format!("{}.", notes.join("; ")));
    (lines, note)
}

fn ghost_dialog_button(cx: &App) -> ButtonCustomVariant {
    let palette = palette::get(cx);
    ButtonCustomVariant::new(cx)
        .hover(palette.hover)
        .active(palette.active)
}

/// The bordered dialog surface shared by the transfer dialogs.
fn dialog_surface(
    id: &'static str,
    role: Role,
    title: &'static str,
    width_rems: f32,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let palette = palette::get(cx);
    div()
        .id(id)
        .role(role)
        .aria_label(title)
        .flex()
        .flex_col()
        .w(rems(width_rems))
        .max_w(window.viewport_size().width * 0.9)
        .p_4()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(palette.background)
        .text_color(palette.foreground)
        .text_sm()
}

/// A titled dialog with a close button, a scrollable body and a row of actions.
#[allow(clippy::too_many_arguments)]
fn titled_dialog(
    id: &'static str,
    role: Role,
    title: &'static str,
    width_rems: f32,
    close_button: Button,
    body: impl IntoElement,
    actions: Div,
    scroll: &ScrollHandle,
    window: &Window,
    cx: &App,
) -> Stateful<Div> {
    let max_body_height =
        (window.viewport_size().height * 0.9 - window.rem_size() * 8.5).max(px(48.));
    dialog_surface(id, role, title, width_rems, window, cx)
        .gap_3()
        .max_h(window.viewport_size().height * 0.9)
        .min_h_0()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().font_semibold().child(title))
                .child(
                    close_button
                        .custom(ghost_dialog_button(cx))
                        .with_size(Size::Small)
                        .icon(Icon::default().data(CLOSE_ICON)),
                ),
        )
        .child(
            div()
                .relative()
                .w_full()
                .min_h_0()
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-body")))
                        .w_full()
                        .min_h_0()
                        .max_h(max_body_height)
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .pr_3()
                        .child(body),
                )
                .vertical_scrollbar(scroll),
        )
        .child(actions.flex_none())
}

fn dialog_actions() -> Div {
    div()
        .flex()
        .items_center()
        .justify_end()
        .flex_wrap()
        .gap_2()
}

fn dialog_button(id: &'static str, label: &'static str, cx: &App) -> Button {
    Button::new(id)
        .custom(ghost_dialog_button(cx))
        .with_size(Size::Small)
        .label(label)
}

pub(super) struct ExportDialog {
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    include_history: bool,
    include_archive: bool,
    history_count: usize,
    archive_count: usize,
    exporting: bool,
    error: Option<SharedString>,
}

impl ExportDialog {
    pub(super) fn new(
        history_count: usize,
        archive_count: usize,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workspace,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            include_history: true,
            include_archive: true,
            history_count,
            archive_count,
            exporting: false,
            error: None,
        }
    }

    pub(super) fn set_exporting(
        &mut self,
        exporting: bool,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.exporting = exporting;
        self.error = error.map(Into::into);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.close_transfer_dialog(window, cx)
        });
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting || (!self.include_history && !self.include_archive) {
            return;
        }
        self.exporting = true;
        self.error = None;
        self.focus.focus(window, cx);
        let include_history = self.include_history;
        let include_archive = self.include_archive;
        let result = self.workspace.update(cx, |workspace, cx| {
            workspace.export_workspace_requests(include_history, include_archive, cx)
        });
        if let Err(error) = result
            .map_err(|error| error.to_string())
            .and_then(|res| res)
        {
            self.exporting = false;
            self.error = Some(error.into());
        }
        cx.notify();
    }

    fn collection_option(
        &self,
        id: &'static str,
        label: &'static str,
        count: usize,
        checked: bool,
        set: fn(&mut Self, bool),
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                Checkbox::new(id)
                    .indicator_color(palette::get(cx).foreground)
                    .with_size(Size::Small)
                    .disabled(self.exporting)
                    .checked(checked)
                    .label(label)
                    .on_change(cx.listener(move |this, checked, _, cx| {
                        set(this, *checked);
                        this.error = None;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(item_count_label(count)),
            )
    }
}

impl Focusable for ExportDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let export_disabled = self.exporting || (!self.include_history && !self.include_archive);
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.collection_option(
                        "export-history",
                        "History",
                        self.history_count,
                        self.include_history,
                        |this, checked| this.include_history = checked,
                        cx,
                    ))
                    .child(self.collection_option(
                        "export-archive",
                        "Archived items",
                        self.archive_count,
                        self.include_archive,
                        |this, checked| this.include_archive = checked,
                        cx,
                    )),
            )
            .when_some(self.error.clone(), |dialog, error| {
                dialog.child(div().text_color(cx.theme().danger).child(error))
            });
        let actions = dialog_actions()
            .child(
                dialog_button("export-cancel", "Cancel", cx)
                    .disabled(self.exporting)
                    .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
            )
            .child(
                Button::new("export-confirm")
                    .primary()
                    .with_size(Size::Small)
                    .disabled(export_disabled)
                    .label(if self.exporting {
                        "Exporting…"
                    } else {
                        "Export"
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
            );
        let close_button = Button::new("close-export-dialog")
            .disabled(self.exporting)
            .accessibility_label("Cancel export")
            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)));
        let dialog = titled_dialog(
            "export-requests-dialog",
            Role::Dialog,
            "Export requests",
            28.,
            close_button,
            body,
            actions,
            &self.scroll,
            window,
            cx,
        )
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                window.prevent_default();
                cx.stop_propagation();
                this.cancel(window, cx);
            }
        }))
        .focus_trap("export-requests-focus-trap", &self.focus);
        modal_overlay("export-requests-backdrop", dialog, window, cx)
    }
}

enum ImportDialogState {
    /// Choosing Add or Replace; `replace` is the Replace confirmation step.
    Confirm {
        file_name: SharedString,
        counts: ImportCounts,
        replace: bool,
        applying: bool,
        error: Option<SharedString>,
    },
    Error {
        file_name: SharedString,
        message: SharedString,
    },
    Done {
        file_name: SharedString,
        result: ImportResult,
    },
}

pub(super) struct ImportDialog {
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    state: ImportDialogState,
}

impl ImportDialog {
    pub(super) fn new(
        summary: ImportSummary,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workspace,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            state: Self::state_from_summary(summary),
        }
    }

    pub(super) fn apply_summary(
        &mut self,
        summary: ImportSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_state(Self::state_from_summary(summary), window, cx);
    }

    pub(super) fn finish(
        &mut self,
        mut result: ImportResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(error) = result.error.take() else {
            let file_name = self.file_name();
            self.set_state(ImportDialogState::Done { file_name, result }, window, cx);
            return;
        };
        match &mut self.state {
            ImportDialogState::Confirm {
                counts,
                replace,
                applying,
                error: current_error,
                ..
            } => {
                if *replace {
                    if let Some(updated) = result.updated_replace_history_count {
                        counts.replace_history = Some(updated);
                    }
                    if let Some(updated) = result.updated_replace_archive_count {
                        counts.replace_archive = Some(updated);
                    }
                } else if let Some(updated) = result.updated_add_evicted_history_count {
                    counts.add_evicted_history = updated;
                }
                *applying = false;
                *current_error = Some(error);
            }
            ImportDialogState::Error { message, .. } => *message = error,
            ImportDialogState::Done { file_name, .. } => {
                let file_name = file_name.clone();
                self.state = ImportDialogState::Error {
                    file_name,
                    message: error,
                };
            }
        }
        self.scroll.set_offset(Point::default());
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn file_name(&self) -> SharedString {
        match &self.state {
            ImportDialogState::Confirm { file_name, .. }
            | ImportDialogState::Error { file_name, .. }
            | ImportDialogState::Done { file_name, .. } => file_name.clone(),
        }
    }

    fn state_from_summary(summary: ImportSummary) -> ImportDialogState {
        if let Some(message) = summary.error {
            ImportDialogState::Error {
                file_name: summary.file_name,
                message,
            }
        } else {
            ImportDialogState::Confirm {
                file_name: summary.file_name,
                counts: ImportCounts {
                    history: summary.history_count,
                    replace_history: summary.replace_history_count,
                    archive: summary.archive_count,
                    replace_archive: summary.replace_archive_count,
                    add_evicted_history: summary.add_evicted_history_count,
                },
                replace: false,
                applying: false,
                error: None,
            }
        }
    }

    fn set_state(&mut self, state: ImportDialogState, window: &mut Window, cx: &mut Context<Self>) {
        self.state = state;
        self.scroll.set_offset(Point::default());
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn is_applying(&self) -> bool {
        matches!(
            self.state,
            ImportDialogState::Confirm { applying: true, .. }
        )
    }

    /// Switches between the Add/Replace choice and the Replace confirmation.
    fn show_replace_confirm(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ImportDialogState::Confirm {
            file_name,
            counts,
            replace,
            applying: false,
            ..
        } = &self.state
        else {
            return;
        };
        if *replace == show {
            return;
        }
        let state = ImportDialogState::Confirm {
            file_name: file_name.clone(),
            counts: *counts,
            replace: show,
            applying: false,
            error: None,
        };
        self.set_state(state, window, cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_applying() {
            return;
        }
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.close_transfer_dialog(window, cx)
        });
    }

    fn apply_mode(&mut self, mode: ImportMode, window: &mut Window, cx: &mut Context<Self>) {
        let ImportDialogState::Confirm {
            replace,
            applying,
            error,
            ..
        } = &mut self.state
        else {
            return;
        };
        if *applying || *replace != (mode == ImportMode::Replace) {
            return;
        }
        *applying = true;
        *error = None;
        self.focus.focus(window, cx);
        let outcome = self
            .workspace
            .update(cx, |workspace, cx| workspace.apply_import(mode, cx));
        if let Err(err) = outcome.map_err(|err| err.to_string()).and_then(|res| res)
            && let ImportDialogState::Confirm {
                applying, error, ..
            } = &mut self.state
        {
            *applying = false;
            *error = Some(err.into());
        }
        cx.notify();
    }

    fn pick_another_file(&self, cx: &mut Context<Self>) {
        let _ = self
            .workspace
            .read_with(cx, |workspace, _| workspace.request_import_file());
    }

    fn render_confirm_step(
        &self,
        file_name: &str,
        counts: ImportCounts,
        applying: bool,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> (&'static str, Div, Div) {
        let muted = cx.theme().muted_foreground;
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().child(import_contents_summary(
                file_name,
                counts.history,
                counts.archive,
            )))
            .child(div().text_color(muted).child(import_scope_hint(
                counts.history.is_some(),
                counts.archive.is_some(),
                counts.add_evicted_history,
            )))
            .when_some(
                add_eviction_warning(counts.add_evicted_history),
                |body, warning| body.child(div().child(warning)),
            )
            .when(applying, |body| {
                body.child(
                    div()
                        .text_color(muted)
                        .child("Importing… Closing this tab may cancel or interrupt the import."),
                )
            })
            .when_some(error, |body, err| {
                body.child(div().text_color(cx.theme().danger).child(err))
            });
        let actions = dialog_actions()
            .child(
                dialog_button("import-cancel", "Cancel", cx)
                    .disabled(applying)
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .child(
                dialog_button("import-replace", "Replace existing…", cx)
                    .border_1()
                    .border_color(cx.theme().border)
                    .disabled(applying)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_replace_confirm(true, window, cx);
                    })),
            )
            .child(
                Button::new("import-add")
                    .primary()
                    .with_size(Size::Small)
                    .disabled(applying)
                    .label("Add to existing")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.apply_mode(ImportMode::Add, window, cx);
                    })),
            );
        ("Import requests", body, actions)
    }

    fn render_replace_confirm_step(
        &self,
        file_name: &str,
        counts: ImportCounts,
        applying: bool,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> (&'static str, Div, Div) {
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().child(replace_confirmation_copy(file_name, counts)))
            .when(applying, |body| {
                body.child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child("Replacing… Closing this tab may cancel or interrupt the import."),
                )
            })
            .when_some(error, |body, err| {
                body.child(div().text_color(cx.theme().danger).child(err))
            });
        let actions = dialog_actions()
            .child(
                dialog_button("import-replace-back", "Back", cx)
                    .disabled(applying)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_replace_confirm(false, window, cx);
                    })),
            )
            .child(
                Button::new("import-replace-confirm")
                    .danger()
                    .with_size(Size::Small)
                    .disabled(applying)
                    .label(replace_confirm_button_label(counts, applying))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.apply_mode(ImportMode::Replace, window, cx);
                    })),
            );
        (
            replace_confirmation_title(counts.history, counts.archive),
            body,
            actions,
        )
    }

    fn render_error_step(
        &self,
        file_name: &str,
        message: &str,
        cx: &mut Context<Self>,
    ) -> (&'static str, Div, Div) {
        let body = div().flex().flex_col().gap_2().child(
            div()
                .text_color(cx.theme().danger)
                .child(format!("“{file_name}”: {message}")),
        );
        let actions = dialog_actions()
            .child(
                dialog_button("import-error-close", "Close", cx)
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .child(
                dialog_button("import-choose-another", "Choose another file…", cx)
                    .border_1()
                    .border_color(cx.theme().border)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_another_file(cx))),
            );
        ("Could not import file", body, actions)
    }

    fn render_done_step(
        &self,
        file_name: &str,
        result: &ImportResult,
        cx: &mut Context<Self>,
    ) -> (&'static str, Div, Div) {
        let muted = cx.theme().muted_foreground;
        let (lines, note) = import_completion_lines(result);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_color(muted)
                    .child(format!("Imported from “{file_name}”.")),
            )
            .children(lines.into_iter().map(|line| div().child(line)))
            .when_some(note, |body, note| {
                body.child(div().text_xs().text_color(muted).child(note))
            });
        let actions = dialog_actions().child(
            Button::new("import-done")
                .primary()
                .with_size(Size::Small)
                .label("Done")
                .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
        );
        ("Import complete", body, actions)
    }
}

impl Focusable for ImportDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ImportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, body, actions) = match &self.state {
            ImportDialogState::Confirm {
                file_name,
                counts,
                replace: false,
                applying,
                error,
            } => self.render_confirm_step(file_name, *counts, *applying, error.clone(), cx),
            ImportDialogState::Confirm {
                file_name,
                counts,
                replace: true,
                applying,
                error,
            } => self.render_replace_confirm_step(file_name, *counts, *applying, error.clone(), cx),
            ImportDialogState::Error { file_name, message } => {
                self.render_error_step(file_name, message, cx)
            }
            ImportDialogState::Done { file_name, result } => {
                self.render_done_step(file_name, result, cx)
            }
        };
        let role = if matches!(self.state, ImportDialogState::Confirm { replace: true, .. }) {
            Role::AlertDialog
        } else {
            Role::Dialog
        };
        let close_button = Button::new("close-import-dialog")
            .disabled(self.is_applying())
            .accessibility_label("Close import dialog")
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let dialog = titled_dialog(
            "import-requests-dialog",
            role,
            title,
            30.,
            close_button,
            body,
            actions,
            &self.scroll,
            window,
            cx,
        )
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                window.prevent_default();
                cx.stop_propagation();
                if matches!(
                    this.state,
                    ImportDialogState::Confirm {
                        replace: true,
                        applying: false,
                        ..
                    }
                ) {
                    this.show_replace_confirm(false, window, cx);
                } else {
                    this.close(window, cx);
                }
            }
        }))
        .focus_trap("import-requests-focus-trap", &self.focus);
        modal_overlay("import-requests-backdrop", dialog, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ImportCounts, ImportMode, ImportResult, ImportSummary, TransferActivity,
        add_eviction_warning, import_completion_lines, import_contents_summary, import_scope_hint,
        replace_confirm_button_label, replace_confirmation_copy, replace_confirmation_title,
    };

    fn counts(
        history: Option<usize>,
        replace_history: Option<usize>,
        archive: Option<usize>,
        replace_archive: Option<usize>,
        add_evicted_history: usize,
    ) -> ImportCounts {
        ImportCounts {
            history,
            replace_history,
            archive,
            replace_archive,
            add_evicted_history,
        }
    }

    #[test]
    fn import_summary_and_result_deserialize_and_format_messages() {
        let summary: ImportSummary = serde_json::from_str(
            r#"{"file_name":"backup.json","history_count":1,"archive_count":3,"replace_archive_count":2,"add_evicted_history_count":1,"error":null}"#,
        )
        .unwrap();
        assert_eq!(summary.replace_archive_count, Some(2));
        assert_eq!(summary.add_evicted_history_count, 1);
        assert_eq!(
            import_contents_summary(
                &summary.file_name,
                summary.history_count,
                summary.archive_count
            ),
            "“backup.json” contains 1 item in history and 3 items in archive."
        );
        assert_eq!(
            import_scope_hint(true, false, 0),
            "Add keeps existing items and skips matching IDs. Replace overwrites existing history after confirmation."
        );
        assert_eq!(
            import_scope_hint(true, false, 2),
            "Add skips matching IDs. Replace overwrites existing history after confirmation."
        );
        assert_eq!(add_eviction_warning(0), None);
        assert_eq!(
            add_eviction_warning(1).as_deref(),
            Some(
                "Adding this file will remove 1 item from existing saved history due to current history retention limits."
            )
        );
        assert_eq!(
            replace_confirmation_title(Some(0), Some(2)),
            "Replace existing history and archive?"
        );
        assert_eq!(
            replace_confirmation_title(Some(0), None),
            "Replace existing history?"
        );
        assert_eq!(
            replace_confirmation_copy("empty.json", counts(Some(0), None, None, None, 0)),
            "Importing “empty.json” in replace mode will permanently clear all saved history (the file list is empty). Open tabs stay open. This cannot be undone."
        );
        assert_eq!(
            replace_confirmation_copy("expired.json", counts(Some(1), Some(0), None, None, 0)),
            "Importing “expired.json” in replace mode will permanently clear all saved history (0 of 1 item in the file will be retained under current history retention limits, open tabs, or duplicate IDs). Open tabs stay open. This cannot be undone."
        );
        assert_eq!(
            replace_confirmation_copy("partial.json", counts(Some(5), Some(2), None, None, 0)),
            "Importing “partial.json” in replace mode will replace all saved history with 2 of 5 items in the file (3 omitted by current history retention limits, open tabs, or duplicate IDs). Open tabs stay open. This cannot be undone."
        );
        assert_eq!(
            replace_confirmation_copy(
                "dedup_archive.json",
                counts(None, None, Some(3), Some(2), 0)
            ),
            "Importing “dedup_archive.json” in replace mode will replace all archived requests with 2 of 3 items in the file (1 duplicate omitted). Open tabs stay open. This cannot be undone."
        );
        assert_eq!(
            replace_confirmation_copy("mixed.json", counts(Some(2), Some(2), Some(0), Some(0), 0)),
            "Importing “mixed.json” in replace mode will replace all saved history with 2 items and permanently clear all archived requests (the file list is empty). Open tabs stay open. This cannot be undone."
        );
        assert_eq!(
            replace_confirm_button_label(counts(Some(0), None, None, None, 0), false),
            "Clear existing"
        );
        assert_eq!(
            replace_confirm_button_label(counts(Some(1), Some(0), None, None, 0), false),
            "Clear existing"
        );
        assert_eq!(
            replace_confirm_button_label(counts(Some(0), None, Some(2), Some(0), 0), false),
            "Clear existing"
        );
        assert_eq!(
            replace_confirm_button_label(counts(Some(0), None, Some(2), Some(2), 0), false),
            "Replace existing"
        );
        assert_eq!(
            replace_confirm_button_label(counts(Some(2), Some(2), Some(2), Some(2), 0), true),
            "Replacing…"
        );

        let result: ImportResult = serde_json::from_str(
            r##"{
                "mode": "add",
                "has_history": true,
                "has_archive": true,
                "added_history": 2,
                "skipped_history": 1,
                "pruned_history": 1,
                "evicted_history": 2,
                "dropped_history": 0,
                "added_archive": 4,
                "skipped_archive": 0,
                "imported_tags": [{"name":"Auth","color":"#3B82F6"}],
                "updated_replace_history_count": 1,
                "updated_replace_archive_count": 3,
                "updated_add_evicted_history_count": 2,
                "error": null
            }"##,
        )
        .unwrap();
        assert_eq!(result.mode, ImportMode::Add);
        assert_eq!(result.mode.key(), "add");
        assert_eq!(result.imported_tags.len(), 1);
        assert_eq!(result.updated_replace_history_count, Some(1));
        assert_eq!(result.updated_replace_archive_count, Some(3));
        assert_eq!(result.updated_add_evicted_history_count, Some(2));
        let (lines, note) = import_completion_lines(&result);
        assert_eq!(
            lines,
            vec![
                "History: added 2 items, skipped 1 duplicate.".to_owned(),
                "Archive: added 4 items.".to_owned(),
            ]
        );
        assert_eq!(
            note.as_deref(),
            Some(
                "2 items removed from existing history by current history retention limits; 1 item omitted by current history retention limits."
            )
        );
        assert_eq!(
            TransferActivity::from_wire("import"),
            Some(TransferActivity::Import)
        );
        assert_eq!(
            TransferActivity::from_wire("export"),
            Some(TransferActivity::Export)
        );
        assert_eq!(
            TransferActivity::from_wire("transfer"),
            Some(TransferActivity::Transfer)
        );
        assert_eq!(TransferActivity::from_wire(""), None);
        assert_eq!(TransferActivity::Import.title(), "Import in progress");
        assert_eq!(TransferActivity::Export.title(), "Export in progress");
        assert_eq!(
            TransferActivity::Transfer.title(),
            "Import or export in progress"
        );
    }
}
