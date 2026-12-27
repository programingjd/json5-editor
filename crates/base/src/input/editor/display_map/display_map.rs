use std::ops::Range;

use gpui::{App, Font, Pixels};
use ropey::Rope;

use super::fold_map::FoldMap;
use super::folding::FoldRange;
use super::spacer_map::{DisplayRow, SpacerMap};
pub use super::text_wrapper::WrappingIndent;
use super::text_wrapper::{FontSpan, LineItem, WrapDisplayPoint};
use super::wrap_map::WrapMap;
use super::{BufferPoint, DisplayPoint};
use crate::input::Point as TreeSitterPoint;
use crate::input::Spacer;
use crate::input::display_map::WrapPoint;
use crate::input::rope_ext::RopeExt as _;

/// DisplayMap is the main interface for Editor/Input display mapping.
///
/// It manages the three-layer projection:
/// 1. Buffer -> Wrap (soft-wrapping)
/// 2. Wrap -> Fold (folding)
/// 3. Fold -> Display (spacers)
///
/// [`crate::input::InputBaseState::display_map`] exposes the editor-owned map
/// through a shared reference for application coordinate queries. Text edits,
/// wrapping, and folding remain owned by the editor state.
///
/// Coordinates describe the prepared text projection, including offscreen
/// lines. They exclude inline completion ghost lines and other painted geometry.
struct PreparedReplacement {
    job: super::WrapJob,
    reset_folds: bool,
    remaining_edits: usize,
    trusted_text: bool,
}

pub struct DisplayMap {
    wrap_map: WrapMap,
    fold_map: FoldMap,
    /// Requested header lines whose fold candidates have not arrived yet.
    spacer_map: SpacerMap,
    /// The spacers as they were last set, before projection.
    spacers: Vec<Spacer>,
    /// The rows version the spacers were last projected at, `None` when they
    /// must be projected again.
    spacers_projected: Option<usize>,
    /// Counts the changes of the spacers, so that [`Self::version`] moves with
    /// them.
    spacers_version: usize,
    prepared_replacement: Option<PreparedReplacement>,
}

impl DisplayMap {
    pub fn new(font: Font, font_size: Pixels, wrap_width: Option<Pixels>) -> Self {
        Self {
            wrap_map: WrapMap::new(font, font_size, wrap_width),
            fold_map: FoldMap::new(),
            spacer_map: SpacerMap::default(),
            spacers: Vec::new(),
            spacers_projected: None,
            spacers_version: 0,
            prepared_replacement: None,
        }
    }

    pub(crate) fn begin_preparation(
        &self,
        text: Rope,
        width: Option<Pixels>,
        indent: WrappingIndent,
    ) -> super::WrapJob {
        self.wrap_map
            .wrapper()
            .begin_preparation(text, width, indent)
    }

    pub(crate) fn preparation_matches(
        &self,
        job: &super::WrapJob,
        width: Option<Pixels>,
        indent: WrappingIndent,
    ) -> bool {
        self.wrap_map
            .wrapper()
            .preparation_matches(job, width, indent)
    }

    /// Install a completed whole-document preparation directly without an extra text comparison.
    pub(crate) fn install_prepared_replacement(&mut self, job: super::WrapJob) {
        debug_assert!(job.is_complete());
        self.prepared_replacement = None;
        let prev_version = self.rows_version();
        self.wrap_map = WrapMap::from_prepared(job, prev_version);
        self.fold_map = FoldMap::new();
        self.rebuild_fold_projection();
    }

    pub(crate) fn stage_prepared_wrap_trusted(&mut self, job: super::WrapJob, reset_folds: bool) {
        debug_assert!(job.is_complete());
        self.prepared_replacement = Some(PreparedReplacement {
            job,
            reset_folds,
            remaining_edits: 1,
            trusted_text: true,
        });
    }

    pub(crate) fn stage_prepared_wrap_after(
        &mut self,
        job: super::WrapJob,
        reset_folds: bool,
        edit_count: usize,
    ) {
        debug_assert!(job.is_complete() && edit_count > 0);
        self.prepared_replacement = Some(PreparedReplacement {
            job,
            reset_folds,
            remaining_edits: edit_count,
            trusted_text: false,
        });
    }

    pub(crate) fn flush_prepared_replacement(&mut self, current_text: &Rope, cx: &mut App) {
        if self.prepared_replacement.take().is_some() {
            self.wrap_map.set_text(current_text, cx);
            self.rebuild_fold_projection();
        }
    }

    // ==================== Core Coordinate Mapping ====================

    pub fn buffer_pos_to_display_pos(&self, pos: BufferPoint) -> DisplayPoint {
        // Buffer → Wrap
        let wrap_pos = self.wrap_map.buffer_pos_to_wrap_pos(pos);

        // Wrap → Fold → Display
        if let Some(fold_row) = self.fold_map.wrap_row_to_display_row(wrap_pos.row) {
            DisplayPoint::new(
                self.spacer_map.fold_row_to_display_row(fold_row),
                wrap_pos.col,
            )
        } else {
            // Cursor is in a folded region, find nearest visible row
            let display_row = self.nearest_visible_display_row(wrap_pos.row);
            DisplayPoint::new(display_row, 0) // Column 0 at fold boundary
        }
    }

    /// Convert display position to buffer position
    ///
    /// A spacer row is read as the nearest row of the line it stands beside.
    pub fn display_pos_to_buffer_pos(&self, pos: DisplayPoint) -> BufferPoint {
        // Display → Fold → Wrap
        let wrap_row = self
            .fold_map
            .display_row_to_wrap_row(self.text_fold_row(pos.row))
            .unwrap_or(0);

        // Wrap → Buffer
        let wrap_pos = WrapPoint::new(wrap_row, pos.col);
        self.wrap_map.wrap_pos_to_buffer_pos(wrap_pos)
    }

    /// A number that changes whenever a buffer line may have taken different
    /// display rows: an edit, a rewrap, a change of folds or of spacers. A wrap
    /// width change rewraps over several frames, changing it on each.
    ///
    /// Compare versions for equality on the same map to invalidate cached
    /// queries. The counter can wrap; it is not a document revision or a count
    /// of edits. Scrolling and inline completion ghost lines do not change it,
    /// nor does a [`crate::input::SpacerProvider`] answering with the spacers
    /// already shown.
    #[inline]
    pub fn version(&self) -> usize {
        self.rows_version().wrapping_add(self.spacers_version)
    }

    /// Like [`Self::version`], without the spacers: what the spacers are
    /// placed by and asked for again at, so that an answer does not ask anew.
    #[inline]
    pub(crate) fn rows_version(&self) -> usize {
        self.wrap_map
            .wrapper()
            .version()
            .wrapping_add(self.fold_map.version())
    }

    /// Get total number of visible display rows, spacer rows included
    #[inline]
    pub fn display_row_count(&self) -> usize {
        self.fold_map.display_row_count() + self.spacer_map.row_count()
    }

    /// Get the buffer line for a given display row
    ///
    /// A spacer row belongs to the line it stands beside.
    pub fn display_row_to_buffer_line(&self, display_row: usize) -> usize {
        let fold_row = match self.spacer_map.display_row(display_row) {
            DisplayRow::Text(fold_row) => fold_row,
            DisplayRow::Spacer(index) => return self.spacer_map.run(index).line,
        };

        // Fold → Wrap
        let wrap_row = self.fold_map.display_row_to_wrap_row(fold_row).unwrap_or(0);

        // Wrap → Buffer line
        self.wrap_map.wrap_row_to_buffer_line(wrap_row)
    }

    /// Get the display row range for a buffer line: [start, end)
    /// Returns None if the buffer line is completely hidden
    ///
    /// The range holds the rows of the line's text, not its spacers.
    pub fn buffer_line_to_display_row_range(&self, line: usize) -> Option<Range<usize>> {
        let rows = self.fold_row_range(line)?;
        Some(
            self.spacer_map.fold_row_to_display_row(rows.start)
                ..self.spacer_map.fold_row_to_display_row(rows.end - 1) + 1,
        )
    }

    /// The fold rows of a buffer line: [start, end)
    /// Returns None if the buffer line is completely hidden
    fn fold_row_range(&self, line: usize) -> Option<Range<usize>> {
        // Buffer line → Wrap row range. Folds hide whole buffer lines, so a
        // line's wrap rows are either all visible or all hidden.
        let wrap_row_range = self.wrap_map.buffer_line_to_wrap_row_range(line);
        if wrap_row_range.is_empty() {
            return None;
        }
        let start = self.fold_map.wrap_row_to_display_row(wrap_row_range.start)?;
        let end = if wrap_row_range.len() == 1 {
            start
        } else {
            self.fold_map
                .wrap_row_to_display_row(wrap_row_range.end - 1)?
        };
        Some(start..end + 1)
    }

    #[inline]
    pub fn is_buffer_line_hidden(&self, line: usize) -> bool {
        self.buffer_line_to_display_row_range(line).is_none()
    }

    pub fn buffer_line_to_display_row(&self, line: usize) -> usize {
        match self.buffer_line_to_display_row_range(line) {
            Some(range) => range.start,
            None => {
                let wrap_row = self.wrap_map.buffer_line_to_first_wrap_row(line);
                self.nearest_visible_display_row(wrap_row)
            }
        }
    }

    /// The next buffer line that is not hidden by a fold after `line`,
    /// or `None` if `line` (and anything folded with it) reaches the end of the buffer.
    pub(crate) fn next_visible_buffer_line(&self, line: usize) -> Option<usize> {
        let last_fold_row = match self.fold_row_range(line) {
            Some(rows) => rows.end - 1,
            None => {
                let wrap_row = self.wrap_map.buffer_line_to_first_wrap_row(line);
                let header_fold_row = self.fold_map.nearest_visible_display_row(wrap_row);
                let header_wrap_row = self.fold_map.display_row_to_wrap_row(header_fold_row)?;
                let header_line = self.wrap_map.wrap_row_to_buffer_line(header_wrap_row);
                self.fold_row_range(header_line)
                    .map_or(header_fold_row, |rows| rows.end - 1)
            }
        };
        let next_wrap_row = self.fold_map.display_row_to_wrap_row(last_fold_row + 1)?;
        Some(self.wrap_map.wrap_row_to_buffer_line(next_wrap_row))
    }

    // ==================== Spacers ====================

    /// Replace the spacers. They are placed again whenever the rows move.
    pub(crate) fn set_spacers(&mut self, spacers: Vec<Spacer>) {
        if spacers == self.spacers {
            return;
        }
        self.spacers = spacers;
        self.spacers_version = self.spacers_version.wrapping_add(1);
        self.spacers_projected = None;
        self.project_spacers();
    }

    /// How many spacer rows there are, beside lines not hidden by a fold.
    #[inline]
    pub(crate) fn spacer_row_count(&self) -> usize {
        self.spacer_map.row_count()
    }

    /// Whether a display row is a spacer row: a blank row that holds no text,
    /// standing above or below a line. See [`Spacer`].
    pub fn is_spacer_row(&self, display_row: usize) -> bool {
        matches!(
            self.spacer_map.display_row(display_row),
            DisplayRow::Spacer(_)
        )
    }

    /// How many spacer rows stand above and below a buffer line.
    pub(crate) fn spacer_rows_beside(&self, line: usize) -> (usize, usize) {
        self.spacer_map.rows_beside(line)
    }

    /// The spacer rows that have a background, beside the buffer lines within
    /// `lines`: the display rows they take, and the color.
    pub(crate) fn spacer_backgrounds(
        &self,
        lines: Range<usize>,
    ) -> impl Iterator<Item = (Range<usize>, gpui::Hsla)> + '_ {
        self.spacer_map
            .runs_beside(lines)
            .filter_map(|(start, run)| Some((start..start + run.rows, run.background?)))
    }

    /// The display row of text nearest a display row: the row itself when it
    /// holds text, else the first one past its spacers in the direction of
    /// `forward`, or the other way when there is none that way.
    pub(crate) fn text_display_row(&self, display_row: usize, forward: bool) -> usize {
        let row = display_row.min(self.display_row_count().saturating_sub(1));
        let DisplayRow::Spacer(index) = self.spacer_map.display_row(row) else {
            return row;
        };
        let before = self.spacer_map.run(index).before;
        let fold_row = if forward && before < self.fold_map.display_row_count() {
            before
        } else {
            before.saturating_sub(1)
        };
        self.spacer_map.fold_row_to_display_row(fold_row)
    }

    /// The fold row a display row stands for: its own, or for a spacer row the
    /// nearest row of the line it stands beside.
    fn text_fold_row(&self, display_row: usize) -> usize {
        match self.spacer_map.display_row(display_row) {
            DisplayRow::Text(fold_row) => fold_row,
            DisplayRow::Spacer(index) => {
                let run = self.spacer_map.run(index);
                if run.above {
                    run.before
                } else {
                    run.before.saturating_sub(1)
                }
            }
        }
    }

    /// Place the spacers again if the rows moved since they were last placed.
    fn project_spacers(&mut self) {
        if self.spacers.is_empty() && self.spacer_map.row_count() == 0 {
            return;
        }
        let version = self.rows_version();
        if self.spacers_projected == Some(version) {
            return;
        }
        self.spacers_projected = Some(version);
        let line_count = self.buffer_line_count();
        let mut map = std::mem::take(&mut self.spacer_map);
        map.rebuild(&self.spacers, |line| {
            (line < line_count)
                .then(|| self.fold_row_range(line))
                .flatten()
        });
        self.spacer_map = map;
    }

    pub fn set_fold_candidates(&mut self, candidates: Vec<FoldRange>) {
        self.fold_map.set_candidates(candidates);
        self.rebuild_fold_projection();
    }

    pub fn set_folded(&mut self, start_line: usize, folded: bool) {
        self.fold_map.set_folded(start_line, folded);
        self.rebuild_fold_projection();
    }

    pub fn toggle_fold(&mut self, start_line: usize) {
        self.fold_map.toggle_fold(start_line);
        self.rebuild_fold_projection();
    }

    #[inline]
    pub fn is_folded_at(&self, start_line: usize) -> bool {
        self.fold_map.is_folded_at(start_line)
    }

    #[inline]
    pub fn is_fold_candidate(&self, start_line: usize) -> bool {
        self.fold_map.is_fold_candidate(start_line)
    }

    #[inline]
    pub fn folded_ranges(&self) -> &[FoldRange] {
        self.fold_map.folded_ranges()
    }

    pub(crate) fn folded_range_at(&self, start_line: usize) -> Option<FoldRange> {
        self.fold_map.folded_range_at(start_line)
    }

    pub(crate) fn fold_covering_line(&self, line: usize) -> Option<FoldRange> {
        self.fold_map.fold_covering_line(line)
    }

    pub fn clear_folds(&mut self) {
        self.fold_map.clear_folds();
        self.rebuild_fold_projection();
    }

    pub fn fold_all(&mut self) {
        self.fold_map.fold_all();
        self.rebuild_fold_projection();
    }

    pub(crate) fn fold_candidates(&self) -> &[FoldRange] {
        self.fold_map.fold_candidates()
    }

    pub(crate) fn set_folded_lines(&mut self, start_lines: impl IntoIterator<Item = usize>) {
        self.fold_map.clear_folds();
        for line in start_lines {
            self.fold_map.set_folded(line, true);
        }
        self.rebuild_fold_projection();
    }

    pub(crate) fn set_scope_folded(
        &mut self,
        scope: FoldRange,
        include_scope: bool,
        folded: bool,
    ) -> bool {
        let changed = self.fold_map.set_scope_folded(scope, include_scope, folded);
        if changed {
            self.rebuild_fold_projection();
        }
        changed
    }

    // ==================== Text and Layout Updates ====================

    pub fn adjust_folds_for_edit(&mut self, old_text: &Rope, range: &Range<usize>, new_text: &str) {
        if self
            .prepared_replacement
            .as_ref()
            .is_some_and(|prepared| prepared.reset_folds)
            || (self.fold_map.folded_ranges().is_empty()
                && self.fold_map.fold_candidates().is_empty())
        {
            return;
        }

        let start_point = old_text.offset_to_point(range.start);
        let end_point = old_text.offset_to_point(range.end.min(old_text.len()));
        let edit_start_line = start_point.row;
        let edit_end_line = if start_point.column == 0
            && end_point.column == 0
            && end_point.row > start_point.row
            && (new_text.is_empty() || new_text.ends_with('\n'))
        {
            end_point.row - 1
        } else {
            end_point.row
        };

        let old_lines_in_range = end_point.row.saturating_sub(edit_start_line);
        let new_lines_in_range = new_text.as_bytes().iter().filter(|&&b| b == b'\n').count();
        let line_delta = new_lines_in_range as isize - old_lines_in_range as isize;

        self.fold_map
            .adjust_folds_for_edit(edit_start_line, edit_end_line, line_delta);
    }

    /// Adjust folds and candidates for a sorted, disjoint batch of `(pre_edit_range, inserted_len)`
    /// edits in a single pass.
    pub(crate) fn adjust_folds_for_edits(
        &mut self,
        old_text: &Rope,
        new_text: &Rope,
        edits: &[(Range<usize>, usize)],
    ) {
        if edits.is_empty()
            || self
                .prepared_replacement
                .as_ref()
                .is_some_and(|prepared| prepared.reset_folds)
            || (self.fold_map.folded_ranges().is_empty()
                && self.fold_map.fold_candidates().is_empty())
        {
            return;
        }

        let old_len = old_text.len();
        let new_len = new_text.len();
        let mut line_edits: Vec<(usize, usize, isize)> = Vec::with_capacity(edits.len());
        let mut byte_delta: isize = 0;

        for (range, inserted_len) in edits {
            let old_start_line = old_text.offset_to_point(range.start.min(old_len)).row;
            let old_end_line = old_text.offset_to_point(range.end.min(old_len)).row;
            let new_start = range.start.saturating_add_signed(byte_delta).min(new_len);
            let new_end = (new_start + *inserted_len).min(new_len);
            let new_start_line = new_text.offset_to_point(new_start).row;
            let new_end_line = new_text.offset_to_point(new_end).row;

            let old_lines = old_end_line.saturating_sub(old_start_line);
            let new_lines = new_end_line.saturating_sub(new_start_line);
            let line_delta = new_lines as isize - old_lines as isize;
            byte_delta += *inserted_len as isize - range.len() as isize;

            if let Some(last) = line_edits.last_mut()
                && old_start_line <= last.1
            {
                last.1 = last.1.max(old_end_line);
                last.2 += line_delta;
            } else {
                line_edits.push((old_start_line, old_end_line, line_delta));
            }
        }

        self.fold_map.adjust_folds_for_edits(&line_edits);
    }

    /// Incrementally update fold candidates after a text edit.
    ///
    /// Extracts new fold candidates on the lines of the edited byte range
    /// and merges them with existing (already adjusted) candidates.
    pub fn update_fold_candidates_for_edit(
        &mut self,
        extract_fold_ranges: impl FnOnce(Range<usize>, &Rope) -> Vec<FoldRange>,
        edit_byte_range: Range<usize>,
        new_text: &Rope,
    ) {
        let new_start_line = new_text.offset_to_point(edit_byte_range.start).row;
        let new_end_line = new_text
            .offset_to_point(edit_byte_range.end.min(new_text.len()))
            .row;

        let new_candidates = extract_fold_ranges(edit_byte_range, new_text);
        self.fold_map
            .merge_candidates_for_edit(new_start_line, new_end_line, new_candidates);
    }

    /// Incrementally update fold candidates after a sorted batch of post-edit byte ranges.
    ///
    /// Adjacent or overlapping edited line ranges are coalesced so the extractor and
    /// candidate merge run once per contiguous span instead of once per edit.
    pub(crate) fn update_fold_candidates_for_edits(
        &mut self,
        mut extract_fold_ranges: impl FnMut(Range<usize>, &Rope) -> Vec<FoldRange>,
        edit_byte_ranges: &[Range<usize>],
        new_text: &Rope,
    ) {
        if edit_byte_ranges.is_empty() {
            return;
        }
        let text_len = new_text.len();
        let mut merged_bytes: Vec<Range<usize>> = Vec::new();
        let mut merged_lines: Vec<std::ops::RangeInclusive<usize>> = Vec::new();

        for range in edit_byte_ranges {
            let start = range.start.min(text_len);
            let end = range.end.min(text_len);
            let start_line = new_text.offset_to_point(start).row;
            let end_line = new_text.offset_to_point(end).row;

            if let Some(last_lines) = merged_lines.last_mut()
                && start_line <= last_lines.end().saturating_add(1)
            {
                *last_lines = *last_lines.start()..=(*last_lines.end()).max(end_line);
                if let Some(last_bytes) = merged_bytes.last_mut() {
                    last_bytes.end = last_bytes.end.max(end);
                }
            } else {
                merged_lines.push(start_line..=end_line);
                merged_bytes.push(start..end);
            }
        }

        let mut new_candidates = Vec::new();
        for range in merged_bytes {
            new_candidates.extend(extract_fold_ranges(range, new_text));
        }
        self.fold_map
            .merge_candidates_for_edits(&merged_lines, new_candidates);
    }

    /// Update text (incremental or full)
    pub fn on_text_changed(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        new_text: &Rope,
        cx: &mut App,
    ) {
        if let Some(prepared) = self.prepared_replacement.as_mut()
            && prepared.remaining_edits > 1
        {
            prepared.remaining_edits -= 1;
            return;
        }
        if let Some(prepared) = self.prepared_replacement.take() {
            debug_assert_eq!(prepared.job.text(), changed_text);
            if prepared.trusted_text || prepared.job.text() == changed_text {
                let prev_version = self.rows_version();
                self.wrap_map = WrapMap::from_prepared(prepared.job, prev_version);
                if prepared.reset_folds {
                    self.fold_map = FoldMap::new();
                }
            } else {
                self.wrap_map.set_text(changed_text, cx);
            }
        } else {
            self.wrap_map
                .on_text_changed(changed_text, range, new_text, cx);
        }
        self.rebuild_fold_projection();
    }

    /// Like [`Self::on_text_changed`], but avoids building a temporary `Rope` from
    /// `new_text` when a prepared replacement layout is already staged.
    pub fn on_text_changed_str(
        &mut self,
        changed_text: &Rope,
        range: &Range<usize>,
        new_text: &str,
        cx: &mut App,
    ) {
        if let Some(prepared) = self.prepared_replacement.as_mut()
            && prepared.remaining_edits > 1
        {
            prepared.remaining_edits -= 1;
            return;
        }
        if let Some(prepared) = self.prepared_replacement.take() {
            debug_assert_eq!(prepared.job.text(), changed_text);
            if prepared.trusted_text || prepared.job.text() == changed_text {
                let prev_version = self.rows_version();
                self.wrap_map = WrapMap::from_prepared(prepared.job, prev_version);
                if prepared.reset_folds {
                    self.fold_map = FoldMap::new();
                }
            } else {
                self.wrap_map.set_text(changed_text, cx);
            }
        } else {
            self.wrap_map
                .on_text_changed(changed_text, range, &Rope::from(new_text), cx);
        }
        self.rebuild_fold_projection();
    }

    /// Update text for a sorted, disjoint batch of `(pre_edit_range, inserted_len)` edits
    /// in a single wrap pass and a single fold projection rebuild.
    pub(crate) fn on_text_changed_batch(
        &mut self,
        old_text: &Rope,
        changed_text: &Rope,
        edits: &[(Range<usize>, usize)],
        cx: &mut App,
    ) {
        if edits.is_empty() {
            return;
        }
        if let Some(prepared) = self.prepared_replacement.as_mut()
            && prepared.remaining_edits > edits.len()
        {
            prepared.remaining_edits -= edits.len();
            return;
        }
        if let Some(prepared) = self.prepared_replacement.take() {
            debug_assert_eq!(prepared.job.text(), changed_text);
            if prepared.trusted_text || prepared.job.text() == changed_text {
                let prev_version = self.rows_version();
                self.wrap_map = WrapMap::from_prepared(prepared.job, prev_version);
                if prepared.reset_folds {
                    self.fold_map = FoldMap::new();
                }
            } else {
                self.wrap_map.set_text(changed_text, cx);
            }
            self.rebuild_fold_projection();
            return;
        }
        self.wrap_map
            .on_text_changed_batch(old_text, changed_text, edits, cx);
        self.rebuild_fold_projection();
    }

    /// Update layout parameters (wrap width or font)
    pub(crate) fn set_inline_metrics(
        &mut self,
        metrics: std::rc::Rc<[(std::ops::Range<usize>, Pixels)]>,
        cx: &mut App,
    ) {
        if self.wrap_map.set_inline_metrics(metrics, cx) {
            self.rebuild_fold_projection();
        }
    }

    /// Set the ranges drawn in another weight or style than the font, sorted and disjoint,
    /// so soft wrap measures them as drawn.
    pub(crate) fn set_font_spans(&mut self, spans: std::rc::Rc<[FontSpan]>, cx: &mut App) {
        self.wrap_map.set_font_spans(spans, cx);
        self.rebuild_fold_projection();
    }

    pub fn on_layout_changed(&mut self, wrap_width: Option<Pixels>, cx: &mut App) {
        if self.wrap_map.on_layout_changed(wrap_width, cx) {
            self.rebuild_fold_projection();
        }
    }

    /// Take `wrap_width` as the width to wrap at, leaving the buffer lines whose breaks may
    /// change to [`Self::wrap_lines`] and [`Self::wrap_stale_lines`]. Until then they keep
    /// their old rows.
    pub(crate) fn begin_wrap_width(&mut self, wrap_width: Option<Pixels>, cx: &mut App) {
        self.update_wrap_map(cx, |wrap_map, cx| wrap_map.begin_wrap_width(wrap_width, cx));
    }

    /// Whether some buffer line may still wait to be wrapped at the current width.
    #[inline]
    pub(crate) fn has_stale_lines(&self) -> bool {
        self.wrap_map.wrapper().has_stale_rows()
    }

    /// Wrap at the current width those of `lines`, in ascending order, that still wait for it.
    /// Returns whether any row moved. Lines long enough to take several frames keep their rows
    /// until [`Self::wrap_stale_lines`] has wrapped them.
    pub(crate) fn wrap_lines(&mut self, lines: &[usize], cx: &mut App) -> bool {
        self.update_wrap_map(cx, |wrap_map, cx| wrap_map.wrap_rows(lines, cx)).1
    }

    /// Wrap at the current width the buffer lines of `lines` that wait for it, in order, until
    /// `deadline` passes. Every call makes some progress. Returns the line to continue from:
    /// `lines.end` once none of `lines` waits.
    pub(crate) fn wrap_stale_lines(
        &mut self,
        lines: Range<usize>,
        deadline: web_time::Instant,
        cx: &mut App,
    ) -> usize {
        self.update_wrap_map(cx, |wrap_map, cx| {
            wrap_map.wrap_stale_rows(lines, deadline, cx)
        })
        .0
    }

    /// Runs `update` and projects the folds again if it moved any row. Rows can move in place,
    /// so the row count alone does not show it.
    fn update_wrap_map<R>(
        &mut self,
        cx: &mut App,
        update: impl FnOnce(&mut WrapMap, &mut App) -> R,
    ) -> (R, bool) {
        let version = self.wrap_map.wrapper().version();
        let result = update(&mut self.wrap_map, cx);
        let moved = self.wrap_map.wrapper().version() != version;
        if moved {
            self.rebuild_fold_projection();
        }
        (result, moved)
    }

    pub fn set_wrapping_indent(&mut self, wrapping_indent: WrappingIndent, cx: &mut App) {
        if self.wrap_map.set_wrapping_indent(wrapping_indent, cx) {
            self.rebuild_fold_projection();
        }
    }

    pub(crate) fn set_tab_size(&mut self, tab_size: usize, cx: &mut App) {
        if self.wrap_map.set_tab_size(tab_size, cx) {
            self.rebuild_fold_projection();
        }
    }

    pub(crate) fn wrap_width(&self) -> Option<Pixels> {
        self.wrap_map.wrapper().wrap_width()
    }

    pub(crate) fn prepare_wrap_width(&mut self, wrap_width: Pixels) {
        self.wrap_map.prepare_wrap_width(wrap_width);
    }

    pub(crate) fn font(&self) -> (&Font, Pixels) {
        self.wrap_map.wrapper().font()
    }

    pub fn set_font(&mut self, font: Font, font_size: Pixels, cx: &mut App) {
        if self.wrap_map.set_font(font, font_size, cx) {
            self.rebuild_fold_projection();
        }
    }

    pub fn ensure_text_prepared(&mut self, text: &Rope, cx: &mut App) {
        let did_initialize = self.wrap_map.ensure_text_prepared(text, cx);
        if did_initialize {
            self.rebuild_fold_projection();
        }
    }

    pub fn set_text(&mut self, text: &Rope, cx: &mut App) {
        self.wrap_map.set_text(text, cx);
        self.rebuild_fold_projection();
    }

    // ==================== Internal Helpers ====================

    fn rebuild_fold_projection(&mut self) {
        if !self.fold_map.folded_ranges().is_empty() {
            self.fold_map.rebuild(&self.wrap_map);
        } else {
            // No active folds: identity mapping (wrap_row == display_row).
            // Just update cached count so query methods work without Vec allocation.
            self.fold_map
                .mark_dirty_with_wrap_count(self.wrap_map.wrap_row_count());
        }
        self.project_spacers();
    }

    // ==================== Wrap Display Point Operations ====================

    /// Resolve a byte offset to the display row it is drawn on, through both
    /// soft wrapping and folded regions.
    ///
    /// `line_end_affinity` decides which row an offset that sits exactly on a
    /// soft-wrap boundary belongs to: `true` picks the row the caret is drawn
    /// on when it trails the end of a wrapped line, `false` the row the offset
    /// starts. A row hidden by a fold resolves to the nearest visible row, so
    /// the result is always a row this map can be queried for.
    pub fn offset_to_display_row(&self, offset: usize, line_end_affinity: bool) -> usize {
        let point = self.offset_to_wrap_display_point_with_affinity(offset, line_end_affinity);
        self.wrap_row_to_display_row(point.row)
            .unwrap_or_else(|| self.nearest_visible_display_row(point.row))
    }

    #[inline]
    pub(crate) fn offset_to_wrap_display_point(&self, offset: usize) -> WrapDisplayPoint {
        self.wrap_map.wrapper().offset_to_display_point(offset)
    }

    #[inline]
    pub(crate) fn offset_to_wrap_display_point_with_affinity(
        &self,
        offset: usize,
        line_end_affinity: bool,
    ) -> WrapDisplayPoint {
        self.wrap_map
            .wrapper()
            .offset_to_display_point_with_affinity(offset, line_end_affinity)
    }

    #[inline]
    pub(crate) fn wrap_display_point_to_offset(&self, point: WrapDisplayPoint) -> usize {
        self.wrap_map.wrapper().display_point_to_offset(point)
    }

    #[inline]
    pub(crate) fn wrap_display_point_to_point(&self, point: WrapDisplayPoint) -> TreeSitterPoint {
        self.wrap_map.wrapper().display_point_to_point(point)
    }

    #[inline]
    pub fn wrap_row_to_display_row(&self, wrap_row: usize) -> Option<usize> {
        self.fold_map
            .wrap_row_to_display_row(wrap_row)
            .map(|fold_row| self.spacer_map.fold_row_to_display_row(fold_row))
    }

    #[inline]
    pub fn nearest_visible_display_row(&self, wrap_row: usize) -> usize {
        self.spacer_map
            .fold_row_to_display_row(self.fold_map.nearest_visible_display_row(wrap_row))
    }

    #[inline]
    pub fn display_row_to_wrap_row(&self, display_row: usize) -> Option<usize> {
        match self.spacer_map.display_row(display_row) {
            DisplayRow::Text(fold_row) => self.fold_map.display_row_to_wrap_row(fold_row),
            DisplayRow::Spacer(_) => None,
        }
    }

    /// Resolve a display row and a byte column to a byte offset, the inverse of
    /// [`Self::offset_to_display_row`].
    ///
    /// `column` counts bytes from the start of the row's wrapped content, so a
    /// column past the end of a row clamps to its end, and a row hidden by a
    /// fold resolves against the fold's first row.
    pub fn display_row_column_to_offset(&self, display_row: usize, column: usize) -> usize {
        let wrap_row = self
            .fold_map
            .display_row_to_wrap_row(self.text_fold_row(display_row))
            .unwrap_or(0);
        self.wrap_map
            .wrapper()
            .display_point_to_offset(WrapDisplayPoint::new(wrap_row, 0, column))
    }

    #[inline]
    pub(crate) fn longest_row(&self) -> usize {
        self.wrap_map.wrapper().longest_row()
    }

    // ==================== Access Methods ====================

    #[inline]
    pub(crate) fn line(&self, row: usize) -> Option<&LineItem> {
        self.wrap_map.line(row)
    }

    #[inline]
    pub fn text(&self) -> &Rope {
        self.wrap_map.text()
    }

    #[inline]
    pub fn visible_wrap_row_count_for_buffer_line(&self, line: usize) -> usize {
        self.wrap_map
            .visible_wrap_row_count_for_line(line, &self.fold_map)
    }

    /// The wrap row count, before folding. While lines wait to be wrapped after a wrap width
    /// change, it can change on the next frames.
    #[inline]
    pub fn wrap_row_count(&self) -> usize {
        self.wrap_map.wrap_row_count()
    }

    #[inline]
    pub fn buffer_line_count(&self) -> usize {
        self.wrap_map.buffer_line_count()
    }
}
