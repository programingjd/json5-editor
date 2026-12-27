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
            let Some(range) = self.word_unit_at(offset) else {
                return;
            };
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

    pub(super) fn select_line(&mut self, offset: usize, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.line_unit_at(offset);
        self.undo_manager.break_transaction_coalescing();
        self.selections.remove_all_but_active();
        self.set_selection(range.start, range.end);
        self.selected_unit = Some(SelectionUnit {
            range: *self.active_selection(),
            kind: SelectionUnitKind::Line,
        });
        cx.notify()
    }

    /// The word at `offset`, taking a collapsed range as a word of its own.
    fn word_unit_at(&self, offset: usize) -> Option<Range<usize>> {
        let mut word = TextSelector::word_range(&self.text, offset)?;
        for end in [word.start, word.end] {
            let row = self.text.offset_to_point(end).row;
            if let Some(fold) = self.display_map.fold_covering_line(row) {
                let fold = self.fold_source_boundaries(fold);
                word = split_word_at_fold(word, fold.before_open..fold.after_close, offset);
            }
        }
        Some(word)
    }

    /// The line at `offset`, or every line the fold drawn there collapses.
    fn line_unit_at(&self, offset: usize) -> Range<usize> {
        let row = self
            .text
            .offset_to_point(self.text.clip_offset(offset, Bias::Left))
            .row;
        let (first, last) = self
            .display_map
            .fold_covering_line(row)
            .map_or((row, row), |fold| (fold.start_line, fold.end_line));
        self.text.line_start_offset(first)..self.text.line_end_offset(last)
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
                self.word_unit_at(at)
                    .map_or(offset, |word| if forward { word.end } else { word.start })
            }
            SelectionUnitKind::Line => {
                let line = self.line_unit_at(offset);
                if forward { line.end } else { line.start }
            }
        }
    }
}

/// Punctuation is one word with the delimiters beside it, so the word at `offset` can reach into
/// a collapsed range. Returns the side of it that holds `offset`, or the whole collapsed range.
fn split_word_at_fold(word: Range<usize>, fold: Range<usize>, offset: usize) -> Range<usize> {
    if word.end <= fold.start || word.start >= fold.end {
        return word;
    }
    // Past the end of the text, the word is the one before `offset`.
    let at = offset.min(word.end - 1);
    if at < fold.start {
        word.start..fold.start
    } else if at >= fold.end {
        fold.end..word.end
    } else {
        fold
    }
}

struct TextSelector;
impl TextSelector {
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
    fn words_use_utf8_boundaries_and_the_last_word_reaches_the_end() {
        let text = Rope::from("été bbb\r\n  café");
        assert_eq!(TextSelector::word_range(&text, 3), Some(0..5));
        assert_eq!(TextSelector::word_range(&text, 6), Some(6..9));
        assert_eq!(TextSelector::word_range(&text, 16), Some(13..18));
        assert_eq!(TextSelector::word_range(&text, 18), Some(13..18));
        assert_eq!(TextSelector::word_range(&Rope::new(), 0), None);
    }

    #[test]
    fn a_collapsed_range_is_a_word_of_its_own() {
        // `"a":{ 1 item },` with the braces at 4 and 20.
        let fold = 4..21;
        // The colon and the opening brace, then the closing brace and the comma.
        assert_eq!(split_word_at_fold(3..5, fold.clone(), 3), 3..4);
        assert_eq!(split_word_at_fold(3..5, fold.clone(), 4), fold);
        assert_eq!(split_word_at_fold(20..22, fold.clone(), 20), fold);
        assert_eq!(split_word_at_fold(20..22, fold.clone(), 21), 21..22);
        // Below a collapsed last line, the caret is past the closing brace.
        assert_eq!(split_word_at_fold(20..21, fold.clone(), 21), fold);
        // Words beside it are left alone.
        assert_eq!(split_word_at_fold(1..2, fold.clone(), 1), 1..2);
        assert_eq!(split_word_at_fold(21..22, fold.clone(), 21), 21..22);
    }
}
