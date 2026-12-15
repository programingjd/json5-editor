//! Cooperative wrap preparation and replay for large undo/redo transitions.
use std::ops::Range;
use std::time::Duration;

use gpui::{AppContext as _, Context, Window};

use super::display_map::RewrapJob;
use super::kind::InputModeKind;
use super::paste::{PASTE_PREPARE_FORCE_BYTES, PASTE_PREPARE_MIN_BYTES};
use super::rewrap::yield_layout;
use super::state::{
    InputBaseState, InputEvent, InputTextChange, InputTextChangeOrigin, InputTextEdit,
};
use crate::input::RopeExt as _;

const HISTORY_SYNC_BUDGET: Duration = Duration::from_millis(8);
const HISTORY_BUSY_DELAY: Duration = Duration::from_millis(200);

/// Direction of a long-running history replay that has passed the progress delay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryReplay {
    /// Undoing a recorded editing transaction.
    Undo,
    /// Redoing a previously undone editing transaction.
    Redo,
}

impl<M: InputModeKind> InputBaseState<M> {
    /// Whether an asynchronous undo/redo layout replay has passed the progress delay.
    pub fn history_busy(&self) -> Option<HistoryReplay> {
        self.history_busy
    }

    pub(super) fn is_replaying_history_async(&self) -> bool {
        self.history_task.is_some()
    }

    /// Cancels any pending asynchronous undo/redo preparation and clears its spinner state.
    pub(super) fn cancel_pending_history(&mut self, cx: &mut Context<Self>) {
        self.history_epoch = self.history_epoch.wrapping_add(1);
        self.history_task = None;
        if self.history_busy.take().is_some() {
            cx.notify();
        }
    }

    fn finish_history_if_epoch(&mut self, epoch: u64, cx: &mut Context<Self>) {
        if self.history_epoch != epoch {
            return;
        }
        self.cancel_pending_history(cx);
    }

    fn should_prepare_history_replacement(
        &self,
        covers_full_doc: bool,
        total_inserted: usize,
        total_removed: usize,
        next_len: usize,
    ) -> bool {
        if total_inserted.max(total_removed) < PASTE_PREPARE_MIN_BYTES {
            return false;
        }
        covers_full_doc
            || (total_inserted >= PASTE_PREPARE_MIN_BYTES
                && (total_inserted.saturating_mul(2) >= next_len
                    || total_inserted >= PASTE_PREPARE_FORCE_BYTES))
            || (total_removed >= PASTE_PREPARE_MIN_BYTES
                && total_removed.saturating_mul(2) >= next_len)
    }

    fn begin_history_wrap_preparation(&self, undo: bool, window: &mut Window) -> Option<RewrapJob> {
        if !self.is_multi_line()
            || self.inline_tokens.is_some()
            || self.ime_marked_range.is_some()
            || self.last_layout.is_none()
        {
            return None;
        }
        let changes = if undo {
            self.undo_manager.peek_undo()
        } else {
            self.undo_manager.peek_redo()
        }?;
        if changes.is_empty() || changes.iter().any(|change| change.token_delta.is_some()) {
            return None;
        }
        let mut raw_inserted = 0usize;
        let mut total_removed = 0usize;
        let mut delta = 0isize;
        for change in changes {
            let (removed, inserted) = if undo {
                (change.new_range.len(), change.old_text.len())
            } else {
                (change.old_range.len(), change.new_text.len())
            };
            raw_inserted = raw_inserted.saturating_add(inserted);
            total_removed = total_removed.saturating_add(removed);
            delta = delta.saturating_add(inserted as isize - removed as isize);
        }
        let covers_full_doc = match changes {
            [change] => {
                let range: Range<usize> = if undo {
                    change.new_range.into()
                } else {
                    change.old_range.into()
                };
                range == (0..self.text.len())
            }
            _ => false,
        };
        let estimated_next_len = (self.text.len() as isize + delta).max(0) as usize;
        if !self.should_prepare_history_replacement(
            covers_full_doc,
            raw_inserted,
            total_removed,
            estimated_next_len,
        ) {
            return None;
        }

        let mut next_rope = self.text.clone();
        let mut total_inserted = 0usize;
        let mut apply_step = |range: Range<usize>, text: &str| -> Option<()> {
            if range.start > range.end
                || range.end > next_rope.len()
                || !next_rope.is_char_boundary(range.start)
                || !next_rope.is_char_boundary(range.end)
            {
                return None;
            }
            let normalized = self.normalize_input(text);
            total_inserted = total_inserted.saturating_add(normalized.len());
            next_rope.replace(range, &normalized);
            Some(())
        };
        if undo {
            for change in changes.iter().rev() {
                apply_step(change.new_range.into(), &change.old_text)?;
            }
        } else {
            for change in changes {
                apply_step(change.old_range.into(), &change.new_text)?;
            }
        }
        if !self.should_prepare_history_replacement(
            covers_full_doc,
            total_inserted,
            total_removed,
            next_rope.len(),
        ) {
            return None;
        }

        let wrap_width = self.expected_wrap_width_for_text(&next_rope, window);
        Some(
            self.display_map
                .begin_preparation(next_rope, wrap_width, self.wrapping_indent),
        )
    }

    pub(super) fn replay_history(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_editable() {
            return;
        }
        self.cancel_pending_paste(cx);
        self.undo_manager.commit_all_transactions();

        let Some(mut job) = self.begin_history_wrap_preparation(undo, window) else {
            self.apply_history_replay(undo, None, window, cx);
            return;
        };

        let started = web_time::Instant::now();
        while started.elapsed() < HISTORY_SYNC_BUDGET {
            let complete = job.advance(cx);
            if complete {
                if !job.has_complete_layout() {
                    self.apply_history_replay(undo, None, window, cx);
                    return;
                }
                if self.preparation_matches_state(&job, window) {
                    self.apply_history_replay(undo, Some(job), window, cx);
                    return;
                }
                break;
            }
        }

        let epoch = self.history_epoch.wrapping_add(1);
        self.history_epoch = epoch;
        let expected_revision = self.document_revision;
        let expected_history_generation = self.undo_manager.history_generation();
        let direction = if undo {
            HistoryReplay::Undo
        } else {
            HistoryReplay::Redo
        };
        let mut busy_shown = started.elapsed() >= HISTORY_BUSY_DELAY;
        if busy_shown {
            self.history_busy = Some(direction);
            cx.notify();
            window.refresh();
        }
        let window_handle = window.window_handle();
        let mut job = Some(job);
        self.history_task = Some(cx.spawn(async move |this, cx| {
            loop {
                yield_layout().await;
                let continue_work = match cx.update_window(window_handle, |_, window, cx| {
                    this.update(cx, |state, cx| {
                        if state.history_epoch != epoch {
                            return false;
                        }
                        if state.disabled
                            || state.readonly
                            || state.temporarily_readonly
                            || state.document_revision != expected_revision
                            || state.undo_manager.history_generation()
                                != expected_history_generation
                        {
                            state.finish_history_if_epoch(epoch, cx);
                            return false;
                        }
                        let Some(mut current) = job.take() else {
                            return false;
                        };
                        if !state.preparation_matches_state(&current, window) {
                            let width =
                                state.expected_wrap_width_for_text(current.text(), window);
                            current = state.display_map.begin_preparation(
                                current.text().clone(),
                                width,
                                state.wrapping_indent,
                            );
                        }
                        let complete = current.advance(cx);
                        if complete {
                            if !current.has_complete_layout() {
                                state.commit_async_history_replay(
                                    epoch,
                                    undo,
                                    expected_revision,
                                    expected_history_generation,
                                    None,
                                    window,
                                    cx,
                                );
                                return false;
                            }
                            if state.preparation_matches_state(&current, window) {
                                state.commit_async_history_replay(
                                    epoch,
                                    undo,
                                    expected_revision,
                                    expected_history_generation,
                                    Some(current),
                                    window,
                                    cx,
                                );
                                return false;
                            }
                        }
                        job = Some(current);
                        if !busy_shown && started.elapsed() >= HISTORY_BUSY_DELAY {
                            busy_shown = true;
                            state.history_busy = Some(direction);
                            cx.notify();
                            window.refresh();
                        }
                        true
                    })
                }) {
                    Ok(Ok(continue_work)) => continue_work,
                    Ok(Err(_)) => false,
                    Err(_) => {
                        let _ =
                            this.update(cx, |state, cx| state.finish_history_if_epoch(epoch, cx));
                        false
                    }
                };
                if !continue_work {
                    break;
                }
            }
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_async_history_replay(
        &mut self,
        epoch: u64,
        undo: bool,
        expected_revision: u64,
        expected_history_generation: u64,
        prepared_wrap: Option<RewrapJob>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.history_epoch != epoch {
            return;
        }
        self.history_epoch = self.history_epoch.wrapping_add(1);
        self.history_task = None;
        if !self.disabled
            && !self.readonly
            && !self.temporarily_readonly
            && self.document_revision == expected_revision
            && self.undo_manager.history_generation() == expected_history_generation
        {
            self.rewrap_epoch = self.rewrap_epoch.wrapping_add(1);
            self.rewrap_task = None;
            self.pending_rewrap = None;
            self.committing_history = true;
            self.apply_history_replay(undo, prepared_wrap, window, cx);
            self.committing_history = false;
        }
        if self.history_busy.take().is_some() {
            cx.notify();
        }
        window.refresh();
    }

    fn apply_history_replay(
        &mut self,
        undo: bool,
        prepared_wrap: Option<RewrapJob>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() {
            return;
        }
        let replay = if undo {
            self.undo_manager.undo()
        } else {
            self.undo_manager.redo()
        };
        let Some(replay) = replay else {
            return;
        };
        let token_aware = self.inline_tokens.is_some()
            || replay
                .changes
                .iter()
                .any(|change| change.token_delta.is_some());
        if !token_aware
            && !replay.changes.is_empty()
            && self.inline_tokens.is_none()
            && self.ime_marked_range.is_none()
            && let Some(job) = prepared_wrap
            && job.is_complete()
            && job.has_complete_layout()
            && self.preparation_matches_state(&job, window)
        {
            let reset_folds =
                replay.changes.len() == 1 && replay.changes[0].range == (0..self.text.len());
            self.rewrap_epoch = self.rewrap_epoch.wrapping_add(1);
            self.rewrap_task = None;
            self.pending_rewrap = None;
            self.display_map
                .stage_prepared_wrap_after(job, reset_folds, replay.changes.len());
        }
        let emit_events = self.emit_events;
        let defer_change_emit = token_aware || replay.changes.len() > 1;
        let mut text_edits = Vec::with_capacity(replay.changes.len());
        if defer_change_emit {
            self.emit_events = false;
            self.last_input_edits.clear();
        }
        self.replaying_history = token_aware;
        let prev_committing_history = self.committing_history;
        self.committing_history = true;
        self.undo_manager.set_ignoring(true);
        for change in &replay.changes {
            let range = change.range.clone();
            let text = &change.replacement;
            text_edits.push(InputTextEdit {
                range: range.clone(),
                replacement: text.clone(),
            });
            let range_utf16 = self.range_to_utf16(&range);
            self.replace_text_in_range_silent(Some(range_utf16), text, window, cx);
            self.replay_tokens(&range, text.len(), change.token_delta.as_deref(), undo);
        }
        self.display_map.flush_prepared_replacement(&self.text, cx);
        self.restore_selections(replay.selections);
        self.mode
            .restore_auto_closed_pairs(replay.auto_closed_pairs.unwrap_or_default());
        if token_aware {
            // Token replay bypasses IME normalization; a stale marked range
            // would otherwise describe text that no longer exists.
            self.ime_marked_range = None;
        }
        self.undo_manager.set_ignoring(false);
        self.committing_history = prev_committing_history;
        self.replaying_history = false;
        self.emit_events = emit_events;
        if emit_events && !text_edits.is_empty() {
            cx.emit(InputEvent::DetailedChange(InputTextChange {
                edits: text_edits,
                origin: if undo {
                    InputTextChangeOrigin::Undo
                } else {
                    InputTextChangeOrigin::Redo
                },
            }));
        }
        if defer_change_emit {
            if emit_events {
                self.emit_change(cx);
            } else {
                self.last_input_edits.clear();
            }
        }
        cx.notify();
    }
}
