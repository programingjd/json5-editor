use crate::input::InputModeKind;
use std::ops::Range;

use gpui::{Context, Window};
use ropey::Rope;
use sum_tree::Bias;

use super::{InputBaseState, RopeExt as _, cursor::CursorSelection};
use crate::text_boundary::word_range_from_chars;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub(super) struct CursorId(usize);

impl CursorId {
    pub(super) fn new(id: usize) -> Self {
        Self(id)
    }
}

/// Whether a double or triple click selected a word or a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectionUnitKind {
    Word,
    Line,
}

/// The word or line a double or triple click selected. A drag from the click
/// keeps it selected and extends the selection by whole units.
#[derive(Debug, Clone, Copy)]
pub(super) struct SelectionUnit {
    pub(super) range: CursorSelection,
    pub(super) kind: SelectionUnitKind,
}

impl<M: InputModeKind> InputBaseState<M> {
    pub(super) fn select_word(&mut self, offset: usize, _: &mut Window, cx: &mut Context<Self>) {
        // A masked value renders as one unbroken run of mask characters, so it
        // has no word boundaries to select by. Take all of it instead, rather
        // than let the selection highlight reveal where the words are.
        let range = if self.masked {
            0..self.text.len()
        } else {
            let Some(mut range) = TextSelector::word_range(&self.text, offset) else {
                return;
            };
            let row = self.text.offset_to_point(range.start).row;
            if let Some(fold) = self.display_map.fold_covering_line(row) {
                let boundaries = self.fold_source_boundaries(fold);
                if range.start == boundaries.before_open && range.end == boundaries.after_open {
                    range.end = boundaries.after_close;
                }
            }
            range
        };

        self.undo_manager.break_transaction_coalescing();
        self.selections.remove_all_but_active();
        self.set_selection(range.start, range.end);
        self.active_selection_mut().reversed = false;
        self.selected_unit = Some(SelectionUnit {
            range: *self.active_selection(),
            kind: SelectionUnitKind::Word,
        });
        cx.notify()
    }

    pub(super) fn select_word_to(&mut self, offset: usize, anchor: CursorSelection) {
        let (range, reversed) =
            TextSelector::word_drag_range(&self.text, anchor.start..anchor.end, offset);
        let selection = self.active_selection_mut();
        selection.start = range.start;
        selection.end = range.end;
        selection.reversed = reversed;
        selection.column_anchor = None;
    }

    pub(super) fn select_line(&mut self, offset: usize, _: &mut Window, cx: &mut Context<Self>) {
        let range = {
            let clipped = self.text.clip_offset(offset, Bias::Left);
            let row = self.text.offset_to_point(clipped).row;
            if let Some(fold) = self.display_map.fold_covering_line(row) {
                self.text.line_start_offset(fold.start_line)
                    ..self.text.line_end_offset(fold.end_line)
            } else {
                TextSelector::line_range(&self.text, clipped)
            }
        };
        self.undo_manager.break_transaction_coalescing();
        self.selections.remove_all_but_active();
        self.set_selection(range.start, range.end);
        self.selected_unit = Some(SelectionUnit {
            range: *self.active_selection(),
            kind: SelectionUnitKind::Line,
        });
        cx.notify()
    }

    /// Moves `offset` past the unit a double or triple click selected out to
    /// the far edge of the word or line there, so a drag extends by whole units.
    pub(super) fn snap_to_selected_unit(&self, offset: usize) -> usize {
        let Some(selected) = self.selected_unit else {
            return offset;
        };
        let forward = offset > selected.range.end;
        if !forward && offset >= selected.range.start {
            return offset;
        }
        match selected.kind {
            SelectionUnitKind::Word => {
                // Going forward, the pointer has passed the character before it.
                let at = if forward {
                    self.text.clip_offset(offset - 1, Bias::Left)
                } else {
                    offset
                };
                TextSelector::word_range(&self.text, at)
                    .map_or(offset, |word| if forward { word.end } else { word.start })
            }
            SelectionUnitKind::Line => {
                let line = TextSelector::line_range(&self.text, offset);
                if forward { line.end } else { line.start }
            }
        }
    }
}

struct TextSelector;
impl TextSelector {
    fn word_drag_range(text: &Rope, anchor: Range<usize>, offset: usize) -> (Range<usize>, bool) {
        let offset = text.clip_offset(offset, Bias::Left);
        // Always rebuild from the originally clicked word. Extending the
        // previous selection loses its anchor when the drag changes sides.
        if offset < anchor.start {
            let start = Self::word_range(text, offset).map_or(offset, |range| range.start);
            (start..anchor.end, true)
        } else if offset > anchor.end {
            let end = Self::word_range(text, offset).map_or(offset, |range| range.end);
            (anchor.start..end, false)
        } else {
            (anchor, false)
        }
    }

    pub(crate) fn line_range(text: &Rope, offset: usize) -> Range<usize> {
        let offset = text.clip_offset(offset, Bias::Left);
        let row = text.offset_to_point(offset).row;
        let start = text.line_start_offset(row);
        let end = text.line_end_offset(row);

        start..end
    }

    pub(crate) fn word_range(text: &Rope, offset: usize) -> Option<Range<usize>> {
        let mut offset = text.clip_offset(offset, Bias::Left);
        if offset == text.len() {
            // A click past the last character, as on a Latin word or number that
            // ends a right-to-left paragraph, selects the word ending there.
            let last = text
                .chars_at(offset)
                .reversed()
                .next()
                .filter(|c| !matches!(c, '\n' | '\r'))?;
            offset -= last.len_utf8();
        }
        let char = text.char_at(offset)?;

        let end = offset + char.len_utf8();
        let prev_chars = text.chars_at(offset).reversed().take(128);
        let next_chars = text.chars_at(end).take(128);
        Some(word_range_from_chars(offset, char, prev_chars, next_chars))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_drag_keeps_original_word_when_reversing_and_shrinking() {
        let text = Rope::from("aaaa-bbb-ccc-dddd");
        let anchor = 5..8;
        // One gesture can cross the anchor repeatedly and return to it.
        for (offset, expected, reversed) in [
            (10, 5..12, false),
            (14, 5..17, false),
            (10, 5..12, false),
            (1, 0..8, true),
            (7, 5..8, false),
            (14, 5..17, false),
            (5, 5..8, false),
            (8, 5..8, false),
        ] {
            assert_eq!(
                TextSelector::word_drag_range(&text, anchor.clone(), offset),
                (expected, reversed)
            );
        }
    }

    #[test]
    fn word_drag_handles_document_edges_and_empty_text() {
        let text = Rope::from("aaaa-bbb-ccc-dddd");
        assert_eq!(TextSelector::word_drag_range(&text, 5..8, 0), (0..8, true));
        assert_eq!(
            TextSelector::word_drag_range(&text, 5..8, 100),
            (5..17, false)
        );
        assert_eq!(
            TextSelector::word_drag_range(&Rope::new(), 0..0, 0),
            (0..0, false)
        );
    }

    #[test]
    fn word_drag_uses_utf8_boundaries_and_crosses_lines() {
        let text = Rope::from("été bbb\r\n  café");
        assert_eq!(TextSelector::word_drag_range(&text, 6..9, 3), (0..9, true));
        assert_eq!(
            TextSelector::word_drag_range(&text, 6..9, 16),
            (6..18, false)
        );
        assert_eq!(
            TextSelector::word_drag_range(&text, 6..9, 11),
            (6..13, false)
        );
    }
}
