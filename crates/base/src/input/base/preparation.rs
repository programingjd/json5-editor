//! Detached, cancellable layout preparation for whole-document installation.
use gpui::{Context, SharedString, Window};
use ropey::Rope;
use std::ops::Range;
use sum_tree::Bias;

use crate::input::RopeExt as _;

use super::{
    EditorMode, InputBaseState, cursor::CursorSelection, display_map::RewrapJob,
    kind::InputModeKind as _, undo_manager::EditIntent,
};

/// An unpublished document and its incrementally prepared wrapping layout.
/// Dropping this value cancels preparation without changing the editor.
pub struct InputPreparation {
    job: RewrapJob,
}

impl InputPreparation {
    pub fn byte_len(&self) -> usize {
        self.job.text().len()
    }
    pub fn is_complete(&self) -> bool {
        self.job.is_complete() && self.job.has_complete_layout()
    }

    /// Number of document bytes whose layout has been prepared.
    pub fn processed_bytes(&self) -> usize {
        self.job.processed_bytes()
    }
}

impl InputBaseState<EditorMode> {
    /// Begin preparing a value without changing the current document or history.
    pub fn prepare_value(&self, value: impl Into<SharedString>) -> InputPreparation {
        let value = value.into();
        let content = self.normalize_input(&value);
        let rope = Rope::from(content.as_ref());
        let width = self
            .last_layout
            .as_ref()
            .and_then(|layout| layout.wrap_width);
        let job = self
            .display_map
            .begin_preparation(rope, width, self.wrapping_indent);
        InputPreparation { job }
    }

    /// Prepare one bounded batch. Size/font changes restart only the unpublished layout.
    pub fn advance_preparation(
        &self,
        preparation: &mut InputPreparation,
        cx: &mut Context<Self>,
    ) -> bool {
        let width = self
            .last_layout
            .as_ref()
            .and_then(|layout| layout.wrap_width);
        if !self
            .display_map
            .preparation_matches(&preparation.job, width, self.wrapping_indent)
        {
            preparation.job = self.display_map.begin_preparation(
                preparation.job.text().clone(),
                width,
                self.wrapping_indent,
            );
        }
        preparation.job.advance(cx)
    }

    /// Install a completed value using its prepared layout and reset history as set_value does.
    pub fn set_prepared_value(
        &mut self,
        preparation: InputPreparation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let width = self
            .last_layout
            .as_ref()
            .and_then(|layout| layout.wrap_width);
        if !preparation.is_complete()
            || !self
                .display_map
                .preparation_matches(&preparation.job, width, self.wrapping_indent)
        {
            return false;
        }
        self.rewrap_epoch = self.rewrap_epoch.wrapping_add(1);
        self.rewrap_task = None;
        self.pending_rewrap = None;

        self.cancel_pending_paste(cx);
        self.cancel_pending_history(cx);
        self.inline_tokens = None;
        self.ime_marked_range = None;
        self.ime_original_text = None;
        self.last_input_edits.clear();
        self.pause_blink_cursor(cx);
        EditorMode::hide_context_menu(self, cx);
        EditorMode::clear_inline_completion(self, cx);

        let old_len = self.text.len();
        let new_rope = preparation.job.text().clone();
        let new_len = new_rope.len();
        self.mode.adjust_auto_closed_pair(&(0..old_len), new_len);
        self.text = new_rope;
        EditorMode::adjust_annotations(self, &(0..old_len), new_len);
        self.display_map
            .install_prepared_replacement(preparation.job);

        if let Some(diagnostics) = self.mode.diagnostics_mut() {
            diagnostics.reset(&self.text);
        }
        EditorMode::refresh_language_features(self, window, cx);
        self.update_search(cx);
        self.reset_highlighter(cx);
        self.reset_selection();
        self.reset_lsp_state();
        self.reset_scroll_to_start();
        self.update_preferred_column();
        self.dismiss_touch_selection(cx);
        if self.is_multi_line() {
            self.mode.update_auto_grow(&self.display_map);
        }
        self.undo_manager.clear();
        cx.notify();
        true
    }

    /// Replace the entire document using a completed [`InputPreparation`] while
    /// preserving undo history and emitting change events.
    pub fn replace_all_prepared(
        &mut self,
        preparation: InputPreparation,
        selection: Option<(Range<usize>, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let width = self
            .last_layout
            .as_ref()
            .and_then(|layout| layout.wrap_width);
        if !preparation.is_complete()
            || !self
                .display_map
                .preparation_matches(&preparation.job, width, self.wrapping_indent)
        {
            return false;
        }
        self.rewrap_epoch = self.rewrap_epoch.wrapping_add(1);
        self.rewrap_task = None;
        self.pending_rewrap = None;

        self.cancel_pending_paste(cx);
        self.cancel_pending_history(cx);
        self.inline_tokens = None;
        self.ime_marked_range = None;
        self.ime_original_text = None;
        self.last_input_edits.clear();
        self.pause_blink_cursor(cx);
        EditorMode::hide_context_menu(self, cx);
        EditorMode::clear_inline_completion(self, cx);

        let old_text = self.text.clone();
        let old_len = old_text.len();
        let selections_before: Vec<CursorSelection> = self.selections.iter().copied().collect();
        let auto_closed_pairs_before = self.mode.auto_closed_pairs().clone();

        let new_rope = preparation.job.text().clone();
        let new_len = new_rope.len();
        let new_text_string = new_rope.to_string();

        self.mode.adjust_auto_closed_pair(&(0..old_len), new_len);
        self.text = new_rope;
        EditorMode::adjust_annotations(self, &(0..old_len), new_len);
        self.display_map
            .install_prepared_replacement(preparation.job);

        let edit = Self::full_input_edit(&old_text, &self.text);
        if self.emit_events || self.replaying_history || self.committing_history {
            self.last_input_edits.push((edit, self.text.clone()));
        }

        self.mode.update_highlighter(
            super::mode::HighlighterUpdate {
                selected_range: &(0..old_len),
                old_text: &old_text,
                new_text: &self.text,
                change_text: &new_text_string,
                force: true,
                input_edit: Some(edit),
            },
            window,
            cx,
        );

        if let Some(diagnostics) = self.mode.diagnostics_mut() {
            diagnostics.reset(&self.text);
        }
        EditorMode::refresh_language_features(self, window, cx);
        if self.search_session.is_active() {
            self.search_session.matcher.begin_replacement();
        }
        self.update_search(cx);
        self.reset_highlighter(cx);

        let has_selection = selection.is_some();
        if let Some((range, reversed)) = selection {
            let start = self.text.clip_offset(range.start.min(new_len), Bias::Left);
            let end = self.text.clip_offset(range.end.min(new_len), Bias::Right);
            self.selections.remove_all_but_active();
            let mut active = *self.active_selection();
            active.start = start.min(end);
            active.end = start.max(end);
            active.reversed = reversed && active.start != active.end;
            *self.active_selection_mut() = active;
        } else {
            self.reset_selection();
        }
        let selection_after = *self.active_selection();

        self.undo_manager.commit_all_transactions();
        self.undo_manager.begin_transaction_with(EditIntent::Atomic);
        let selection_before = selections_before
            .first()
            .copied()
            .unwrap_or_else(|| (0..0).into());
        if self.push_history(
            &old_text,
            &(0..old_len),
            &new_text_string,
            Some(EditIntent::Atomic),
            selection_before,
            Some(selection_after),
        ) {
            self.undo_manager
                .record_selections(selections_before, vec![selection_after]);
            self.undo_manager.record_auto_closed_pairs(
                auto_closed_pairs_before,
                self.mode.auto_closed_pairs().clone(),
            );
        }
        self.undo_manager.commit_transaction();

        self.reset_lsp_state();
        if !has_selection {
            self.reset_scroll_to_start();
        }
        self.update_preferred_column();
        self.dismiss_touch_selection(cx);
        if self.is_multi_line() {
            self.mode.update_auto_grow(&self.display_map);
        }
        if self.emit_events {
            self.emit_change(cx);
        }
        cx.notify();
        true
    }
}
