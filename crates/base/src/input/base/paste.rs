//! Cooperative clipboard paste transformation and layout preparation.
use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext as _, ClipboardItem, Context, Pixels, Window, px};
use ropey::Rope;

use super::cursor::CursorSelection;
use super::display_map::RewrapJob;
use super::element::{line_number_digits_width, line_number_len};
use super::kind::InputModeKind;
use super::rewrap::yield_layout;
use super::state::InputBaseState;
use super::undo_manager::EditIntent;
use crate::input::RopeExt as _;

const PASTE_SYNC_BUDGET: Duration = Duration::from_millis(8);
const PASTE_BATCH_BUDGET: Duration = Duration::from_millis(8);
const PASTE_BUSY_DELAY: Duration = Duration::from_millis(200);
pub(super) const PASTE_PREPARE_MIN_BYTES: usize = 64 * 1024;
pub(super) const PASTE_PREPARE_FORCE_BYTES: usize = 512 * 1024;

/// How a clipboard paste transformation proceeds.
pub enum PasteTransform {
    /// Insert this text without incremental transformation steps.
    Unchanged(String),
    /// Transform the pasted text incrementally before inserting it.
    Incremental(Box<dyn PasteTransformer>),
}

/// One step of an incremental clipboard paste transformation.
pub enum PasteTransformStep {
    /// More formatting work remains.
    Pending,
    /// Transformation is finished with the final text to insert.
    Ready(String),
}

/// Incremental state machine for transforming clipboard paste content without
/// blocking browser frames.
pub trait PasteTransformer {
    /// Perform one bounded chunk of work.
    fn step(&mut self) -> PasteTransformStep;
}

enum AsyncPastePhase {
    Transform(Box<dyn PasteTransformer>),
    PrepareLayout { text: String, job: RewrapJob },
}

impl<M: InputModeKind> InputBaseState<M> {
    /// Whether an incremental paste operation has passed the progress delay and
    /// is still running.
    pub fn is_paste_busy(&self) -> bool {
        self.paste_busy
    }

    /// Transform pasted text before the input inserts it.
    pub fn set_clipboard_paste_transformer(
        &mut self,
        transformer: impl Fn(&Self, String) -> PasteTransform + 'static,
    ) {
        self.clipboard_paste_transformer = Some(Rc::new(transformer));
    }

    pub(super) fn cancel_pending_paste(&mut self, cx: &mut Context<Self>) {
        self.paste_epoch = self.paste_epoch.wrapping_add(1);
        self.paste_task = None;
        if self.paste_busy {
            self.paste_busy = false;
            cx.notify();
        }
    }

    pub(super) fn begin_paste_request(&mut self) -> u64 {
        self.paste_epoch = self.paste_epoch.wrapping_add(1);
        self.paste_epoch
    }

    fn finish_paste_if_epoch(&mut self, epoch: u64, cx: &mut Context<Self>) {
        if self.paste_epoch != epoch {
            return;
        }
        self.paste_epoch = self.paste_epoch.wrapping_add(1);
        self.paste_task = None;
        if self.paste_busy {
            self.paste_busy = false;
            cx.notify();
        }
    }

    pub(super) fn expected_wrap_width_for_text(
        &self,
        next_text: &Rope,
        window: &mut Window,
    ) -> Option<Pixels> {
        let wrap_width = self.last_layout.as_ref()?.wrap_width?;
        if !self.mode.line_number() {
            return Some(wrap_width);
        }
        let reserved = self.gutter_reserved_digits.unwrap_or(0);
        let old_digits = line_number_len(self.text.lines_len()).max(reserved);
        let new_digits = line_number_len(next_text.lines_len()).max(reserved);
        if old_digits == new_digits {
            return Some(wrap_width);
        }
        let (font, font_size) = self.display_map.font();
        let font = font.clone();
        let font_size = self.gutter_line_number_font_size.unwrap_or(font_size);
        let old_width = line_number_digits_width(old_digits, font.clone(), font_size, window);
        let new_width = line_number_digits_width(new_digits, font, font_size, window);
        Some((wrap_width - (new_width - old_width)).max(px(1.)))
    }

    pub(super) fn preparation_matches_state(&self, job: &RewrapJob, window: &mut Window) -> bool {
        let width = self.expected_wrap_width_for_text(job.text(), window);
        self.display_map
            .preparation_matches(job, width, self.wrapping_indent)
    }

    pub(super) fn should_prepare_wrap_replacement(
        &self,
        range: &Range<usize>,
        inserted_bytes: usize,
    ) -> bool {
        inserted_bytes >= PASTE_PREPARE_MIN_BYTES
            && (*range == (0..self.text.len())
                || inserted_bytes.saturating_mul(2) >= self.text.len()
                || inserted_bytes >= PASTE_PREPARE_FORCE_BYTES)
    }

    fn begin_paste_wrap_preparation(
        &self,
        text: String,
        window: &mut Window,
    ) -> Result<(String, RewrapJob), String> {
        if !self.is_multi_line()
            || !self.selections.is_single()
            || self.inline_tokens.is_some()
            || self.ime_marked_range.is_some()
            || self.last_layout.is_none()
        {
            return Err(text);
        }
        let range = self.selected_range();
        if !self.should_prepare_wrap_replacement(&range, text.len()) {
            return Err(text);
        }

        let normalized = match self.normalize_input(&text) {
            Cow::Borrowed(_) => text,
            Cow::Owned(normalized) => normalized,
        };
        let next_rope = if range == (0..self.text.len()) {
            Rope::from(normalized.as_str())
        } else {
            let mut next_rope = self.text.clone();
            next_rope.replace(range, &normalized);
            next_rope
        };
        let wrap_width = self.expected_wrap_width_for_text(&next_rope, window);
        let job = self
            .display_map
            .begin_preparation(next_rope, wrap_width, self.wrapping_indent);
        Ok((normalized, job))
    }

    /// Inserts the clipboard text the way `Paste` does: one atomic edit,
    /// newlines dropped on a single-line input, one line per selection when
    /// the counts match on a multi-line one. A clipboard without text (an
    /// image, say) is left alone rather than replacing the selection with
    /// nothing.
    pub(super) fn insert_clipboard(
        &mut self,
        clipboard: ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() {
            self.cancel_pending_paste(cx);
            return;
        }
        self.cancel_pending_paste(cx);
        let Some(text) = clipboard.text().filter(|text| !text.is_empty()) else {
            return;
        };
        if self.handle_clipboard_paste(&text) {
            return;
        }

        let started = web_time::Instant::now();
        let transform = match self.clipboard_paste_transformer.as_ref() {
            Some(transformer) => transformer(self, text),
            None => PasteTransform::Unchanged(text),
        };

        let mut phase = match transform {
            PasteTransform::Unchanged(text) => {
                match self.begin_paste_wrap_preparation(text, window) {
                    Ok((text, job)) => AsyncPastePhase::PrepareLayout { text, job },
                    Err(text) => {
                        self.commit_clipboard_text(text, None, window, cx);
                        return;
                    }
                }
            }
            PasteTransform::Incremental(transformer) => AsyncPastePhase::Transform(transformer),
        };

        while started.elapsed() < PASTE_SYNC_BUDGET {
            match phase {
                AsyncPastePhase::Transform(mut transformer) => match transformer.step() {
                    PasteTransformStep::Pending => {
                        phase = AsyncPastePhase::Transform(transformer);
                    }
                    PasteTransformStep::Ready(text) => {
                        match self.begin_paste_wrap_preparation(text, window) {
                            Ok((text, job)) => {
                                phase = AsyncPastePhase::PrepareLayout { text, job };
                            }
                            Err(text) => {
                                self.commit_clipboard_text(text, None, window, cx);
                                return;
                            }
                        }
                    }
                },
                AsyncPastePhase::PrepareLayout { text, mut job } => {
                    let complete = job.advance(cx);
                    if complete {
                        if !job.has_complete_layout() {
                            self.commit_clipboard_text(text, None, window, cx);
                            return;
                        }
                        if self.preparation_matches_state(&job, window) {
                            self.commit_clipboard_text(text, Some(job), window, cx);
                            return;
                        }
                        phase = AsyncPastePhase::PrepareLayout { text, job };
                        break;
                    }
                    phase = AsyncPastePhase::PrepareLayout { text, job };
                }
            }
        }

        let epoch = self.paste_epoch.wrapping_add(1);
        self.paste_epoch = epoch;
        let target = self.paste_target();
        let mut busy_shown = started.elapsed() >= PASTE_BUSY_DELAY;
        if busy_shown {
            self.paste_busy = true;
            cx.notify();
            window.refresh();
        }
        let window_handle = window.window_handle();
        let mut phase = Some(phase);
        self.paste_task = Some(cx.spawn(async move |this, cx| {
            loop {
                yield_layout().await;
                let continue_work = match cx.update_window(window_handle, |_, window, cx| {
                    this.update(cx, |state, cx| {
                        if state.paste_epoch != epoch {
                            return false;
                        }
                        if !state.is_editable()
                            || !state.focus_handle.is_focused(window)
                            || state.paste_target() != target
                        {
                            state.finish_paste_if_epoch(epoch, cx);
                            return false;
                        }
                        let batch_started = web_time::Instant::now();
                        while batch_started.elapsed() < PASTE_BATCH_BUDGET {
                            let Some(current) = phase.take() else {
                                return false;
                            };
                            match current {
                                AsyncPastePhase::Transform(mut transformer) => {
                                    match transformer.step() {
                                        PasteTransformStep::Pending => {
                                            phase = Some(AsyncPastePhase::Transform(transformer));
                                        }
                                        PasteTransformStep::Ready(text) => {
                                            match state.begin_paste_wrap_preparation(text, window) {
                                                Ok((text, job)) => {
                                                    phase = Some(AsyncPastePhase::PrepareLayout {
                                                        text,
                                                        job,
                                                    });
                                                }
                                                Err(text) => {
                                                    state.commit_async_paste(
                                                        epoch, text, None, window, cx,
                                                    );
                                                    return false;
                                                }
                                            }
                                        }
                                    }
                                }
                                AsyncPastePhase::PrepareLayout { text, mut job } => {
                                    if !state.preparation_matches_state(&job, window) {
                                        let width = state
                                            .expected_wrap_width_for_text(job.text(), window);
                                        job = state.display_map.begin_preparation(
                                            job.text().clone(),
                                            width,
                                            state.wrapping_indent,
                                        );
                                    }
                                    let complete = job.advance(cx);
                                    if complete {
                                        if !job.has_complete_layout() {
                                            state.commit_async_paste(
                                                epoch, text, None, window, cx,
                                            );
                                            return false;
                                        }
                                        if state.preparation_matches_state(&job, window) {
                                            state.commit_async_paste(
                                                epoch,
                                                text,
                                                Some(job),
                                                window,
                                                cx,
                                            );
                                            return false;
                                        }
                                    }
                                    phase = Some(AsyncPastePhase::PrepareLayout { text, job });
                                    break;
                                }
                            }
                        }
                        if !busy_shown && started.elapsed() >= PASTE_BUSY_DELAY {
                            busy_shown = true;
                            state.paste_busy = true;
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
                            this.update(cx, |state, cx| state.finish_paste_if_epoch(epoch, cx));
                        false
                    }
                };
                if !continue_work {
                    break;
                }
            }
        }));
    }

    fn commit_async_paste(
        &mut self,
        epoch: u64,
        text: String,
        prepared_wrap: Option<RewrapJob>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.paste_epoch != epoch {
            return;
        }
        self.paste_epoch = self.paste_epoch.wrapping_add(1);
        self.paste_task = None;
        self.committing_paste = true;
        self.commit_clipboard_text(text, prepared_wrap, window, cx);
        self.committing_paste = false;
        if self.paste_busy {
            self.paste_busy = false;
            cx.notify();
        }
        window.refresh();
    }

    fn commit_clipboard_text(
        &mut self,
        mut new_text: String,
        prepared_wrap: Option<RewrapJob>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A paste is one atomic edit, never part of a typing run.
        self.undo_manager.set_pending_intent(EditIntent::Atomic);

        if !self.is_multi_line() {
            // Each line break in pasted text becomes one space, as browsers do
            // for a one-line field, so `12\n34` stays two words. A number field
            // keeps dropping them: a space is not a digit. Tabs are still
            // dropped by `normalize_input`.
            if !matches!(self.mask_pattern, super::mask_pattern::MaskPattern::Number { .. }) {
                new_text = new_text.replace("\r\n", " ").replace(['\r', '\n'], " ");
            } else {
                new_text = new_text.replace('\n', "");
            }
            self.replace_text_in_range_silent(None, &new_text, window, cx);
            return;
        }

        // Distribute one clipboard line per selection when the counts match.
        // Otherwise insert the whole clipboard text at each cursor.
        if !self.selections.is_single() {
            self.selections.merge_overlapping();
        }
        let count = self.selections.len();
        if count > 1 {
            let lines: Vec<&str> = new_text
                .split_terminator('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .collect();
            if lines.len() == count {
                let mut selections: Vec<CursorSelection> = self.selections.iter().copied().collect();
                selections.sort_by_key(|sel| sel.start);
                let edits: Vec<(Range<usize>, String)> = selections
                    .iter()
                    .zip(lines)
                    .map(|(sel, line)| (sel.start..sel.end, line.to_owned()))
                    .collect();
                self.replace_text_in_ranges(&edits, window, cx);
                self.scroll_to(self.cursor(), None, cx);
                return;
            }
        }

        if count == 1
            && let Some(job) = prepared_wrap
            && job.is_complete()
            && job.has_complete_layout()
            && self.preparation_matches_state(&job, window)
            && self.inline_tokens.is_none()
            && self.ime_marked_range.is_none()
        {
            self.rewrap_epoch = self.rewrap_epoch.wrapping_add(1);
            self.rewrap_task = None;
            self.pending_rewrap = None;
            let range = self.selected_range();
            let reset_folds = range == (0..self.text.len());
            let next_rope = job.text().clone();
            self.display_map.stage_prepared_wrap_trusted(job, reset_folds);
            self.replace_prepared_paste_range(range, &new_text, next_rope, window, cx);
            self.scroll_to(self.cursor(), None, cx);
            return;
        }

        self.replace_text_in_range_silent(None, &new_text, window, cx);
        self.scroll_to(self.cursor(), None, cx);
    }
}
