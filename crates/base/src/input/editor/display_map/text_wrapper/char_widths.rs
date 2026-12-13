//! Wrapping lines with tabs and non-ASCII text by summing per-character widths.
//!
//! In a monospace font the width of a line is the sum of the advances of its characters, so a
//! line made only of characters that never combine with a neighbor can be measured without
//! shaping every prefix of it. New characters are shaped once, many to a shaping call, and each
//! distinct line is compared with the shaper once, so a wrong sum is caught before a break could
//! move. Lines of printable ASCII and tabs share one such comparison, because their widths come
//! from the checked monospace table.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};

use gpui::{Pixels, px};
use unicode_segmentation::UnicodeSegmentation as _;

use super::monospace::{MonospaceWidths, TABLE_CHARS, is_printable_ascii};
use crate::input::tab_stops::next_tab_stop;

/// Capacity, in entries, above which a wrap pass releases the line buffers.
const MAX_RETAINED_ENTRIES: usize = 64 * 1024;

/// Checked lines remembered before the record is cleared.
const MAX_CHECKED_LINES: usize = 1 << 20;

/// Maximum cached non-fast grapheme clusters.
const MAX_CACHED_GRAPHEMES: usize = 4096;

/// How far a character's eight-fold run may differ from eight times its single advance, in pixels.
const ADVANCE_TOLERANCE: f64 = 0.01;

/// Copies of a new character shaped in a row to measure it.
const RUN_CHARS: usize = 8;

/// New characters measured by one shaping call. Glyph positions are `f32`, so a longer batch
/// would round the positions near its end by more than `ADVANCE_TOLERANCE` allows.
const BATCH_CHARS: usize = 16;

/// Largest difference, in pixels, between a summed and a shaped line width that passes the check.
const LINE_TOLERANCE: f32 = 0.01;

/// Share of a line's width that the check also allows, for long lines. The shaper adds glyph
/// positions in `f32`, whose rounding grows with the width: at about 1000 px it passes
/// `LINE_TOLERANCE`. This share keeps the allowance near a few `f32` steps at any width, so it
/// absorbs that rounding and stays far below one column for lines of normal length. Only a
/// line tens of thousands of columns long allows several pixels.
const LINE_TOLERANCE_RATIO: f32 = 5e-5;

/// Verified advance behavior of one non-ASCII `is_fast_char`.
#[derive(Clone, Copy, Debug)]
enum CharAdvance {
    /// Advance matches the verified monospace cell and is context-independent next to ASCII.
    Monospace(f64),
    /// Constant advance verified on its own and flanked by ASCII, but differs from `ascii`.
    Isolated(f64),
    /// Constant advance on its own, requires per-line verification.
    Checked(f64),
    /// Failed verification; must use shaped path.
    Ineligible,
}

/// Advances of single characters in one font, and the lines already checked against the shaper.
#[derive(Default)]
pub(super) struct CharWidths {
    /// Advance of one printable ASCII character, set from the monospace table.
    ascii: Option<f64>,
    /// Advance of each other eligible character.
    others: HashMap<char, CharAdvance>,
    /// Verified widths of non-fast grapheme clusters (combining marks, zero-width chars, symbols).
    graphemes: HashMap<Box<str>, Option<f64>>,
    checks: LineChecks,
    /// Result of the one check that covers every line of printable ASCII and tabs. `None` until
    /// the first such line.
    ascii_tabs_check: Option<bool>,
    /// Result of the one check that covers lines using only ASCII, tabs, and verified monospace chars.
    monospace_chars_check: Option<bool>,
    /// `prefix[i]` is the summed advance of the characters before byte `i`, tabs counted as 0.
    prefix: Vec<f64>,
    /// Byte offsets of the tabs in the line, in order.
    tabs: Vec<usize>,
    /// Characters of the line that have no entry in `others` yet.
    unmeasured: Vec<char>,
}

impl CharWidths {
    /// Forget everything. Call when the font, the font size, or the tab size changes.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Drop the line buffers when a very long line has grown them past the retained limit.
    pub(super) fn release_excess(&mut self) {
        if self.prefix.capacity() > MAX_RETAINED_ENTRIES {
            self.prefix = Vec::new();
        }
        if self.tabs.capacity() > MAX_RETAINED_ENTRIES {
            self.tabs = Vec::new();
        }
        if self.unmeasured.capacity() > MAX_RETAINED_ENTRIES {
            self.unmeasured = Vec::new();
        }
    }

    /// Widths for `line`, or `None` when the line must be shaped.
    ///
    /// `shaped` returns the shaped width of a string after tab expansion. `glyph_starts` returns
    /// the x position of each glyph of a string, followed by the width of the string.
    pub(super) fn line_widths(
        &mut self,
        line: &str,
        monospace: &MonospaceWidths,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> Option<LineWidths<'_>> {
        if line.is_empty()
            || (tab_stop <= px(0.) && line.contains('\t'))
            || is_printable_ascii(line)
        {
            return None;
        }
        if self.ascii.is_none() {
            let table = monospace.width(TABLE_CHARS)?;
            self.ascii = Some(f64::from(f32::from(table)) / TABLE_CHARS as f64);
        }
        let check_kind = match self.fill_prefix(line, shaped, glyph_starts) {
            Some(kind) => kind,
            None => {
                if self.fill_prefix_graphemes(line, shaped, glyph_starts) {
                    return Some(self.view(tab_stop));
                }
                return None;
            }
        };
        let passed = match check_kind {
            LineCheckKind::AsciiTabs => self.passes_ascii_tabs_check(line, tab_stop, shaped),
            LineCheckKind::MonospaceOnly => {
                self.passes_monospace_chars_check(line, tab_stop, shaped)
            }
            LineCheckKind::PerLine => self.passes_line_check(line, tab_stop, shaped),
        };
        passed.then(|| self.view(tab_stop))
    }

    /// Fill `prefix` and `tabs` for `line`, measuring characters not seen before.
    ///
    /// Returns the verification level required, or `None` when the line holds a
    /// character that is not a single fast char.
    fn fill_prefix(
        &mut self,
        line: &str,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> Option<LineCheckKind> {
        match self.sum_known(line) {
            Summed::Done(kind) => return Some(kind),
            Summed::Ineligible => return None,
            Summed::Unmeasured => {}
        }
        self.measure_new(shaped, glyph_starts);
        match self.sum_known(line) {
            Summed::Done(kind) => Some(kind),
            Summed::Ineligible | Summed::Unmeasured => None,
        }
    }

    /// Fill `prefix` and `tabs` from the advances already known.
    ///
    /// When the line has characters with no advance yet, they are left in `unmeasured` and the
    /// buffers are not complete.
    fn sum_known(&mut self, line: &str) -> Summed {
        let Some(ascii) = self.ascii else {
            return Summed::Ineligible;
        };
        self.prefix.clear();
        self.tabs.clear();
        self.unmeasured.clear();
        self.prefix.reserve(line.len() + 1);
        self.prefix.push(0.0);
        let mut sum = 0.0;
        let mut ascii_and_tabs = true;
        let mut needs_per_line = false;
        let mut prev_isolated = false;
        for (offset, c) in line.char_indices() {
            if c == '\t' {
                self.tabs.push(offset);
                prev_isolated = false;
            } else if matches!(c, ' '..='~') {
                sum += ascii;
                prev_isolated = false;
            } else if is_fast_char(c) {
                ascii_and_tabs = false;
                match self.others.get(&c) {
                    Some(CharAdvance::Monospace(advance)) => {
                        sum += advance;
                        prev_isolated = false;
                    }
                    Some(CharAdvance::Isolated(advance)) => {
                        if prev_isolated {
                            needs_per_line = true;
                        }
                        sum += advance;
                        prev_isolated = true;
                    }
                    Some(CharAdvance::Checked(advance)) => {
                        needs_per_line = true;
                        sum += advance;
                        prev_isolated = true;
                    }
                    Some(CharAdvance::Ineligible) => return Summed::Ineligible,
                    None => {
                        self.unmeasured.push(c);
                        prev_isolated = false;
                    }
                }
            } else {
                return Summed::Ineligible;
            }
            if self.unmeasured.is_empty() {
                for _ in 0..c.len_utf8() {
                    self.prefix.push(sum);
                }
            }
        }
        if self.unmeasured.is_empty() {
            let kind = if ascii_and_tabs {
                LineCheckKind::AsciiTabs
            } else if !needs_per_line {
                LineCheckKind::MonospaceOnly
            } else {
                LineCheckKind::PerLine
            };
            Summed::Done(kind)
        } else {
            Summed::Unmeasured
        }
    }

    /// Grapheme-cluster fallback for lines containing combining marks, zero-width characters,
    /// C1 controls, or standalone symbols (excluding complex/RTL/joining scripts).
    fn fill_prefix_graphemes(
        &mut self,
        line: &str,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> bool {
        let Some(ascii) = self.ascii else {
            return false;
        };
        if line.chars().any(is_complex_script_char) {
            return false;
        }
        // Measure any unmeasured single fast chars first so they share the fast cache.
        self.unmeasured.clear();
        for c in line.chars() {
            if !matches!(c, ' '..='~' | '\t') && is_fast_char(c) && !self.others.contains_key(&c) {
                self.unmeasured.push(c);
            }
        }
        if !self.unmeasured.is_empty() {
            self.measure_new(shaped, glyph_starts);
        }

        self.prefix.clear();
        self.tabs.clear();
        self.prefix.reserve(line.len() + 1);
        self.prefix.push(0.0);
        let mut sum = 0.0;
        let bytes = line.as_bytes();
        for (offset, grapheme) in line.grapheme_indices(true) {
            let advance = if grapheme.len() == 1 {
                let b = bytes[offset];
                if b == b'\t' {
                    self.tabs.push(offset);
                    0.0
                } else if b.wrapping_sub(b' ') <= (b'~' - b' ') {
                    ascii
                } else {
                    let Some(w) = self.measure_grapheme(grapheme, ascii, shaped) else {
                        return false;
                    };
                    w
                }
            } else {
                let mut chars = grapheme.chars();
                let first = chars.next();
                if let (Some(c), None) = (first, chars.next())
                    && is_fast_char(c)
                {
                    match self.others.get(&c) {
                        Some(
                            CharAdvance::Monospace(adv)
                            | CharAdvance::Isolated(adv)
                            | CharAdvance::Checked(adv),
                        ) => *adv,
                        _ => {
                            let Some(w) = self.measure_grapheme(grapheme, ascii, shaped) else {
                                return false;
                            };
                            w
                        }
                    }
                } else {
                    let Some(w) = self.measure_grapheme(grapheme, ascii, shaped) else {
                        return false;
                    };
                    w
                }
            };
            sum += advance;
            for _ in 0..grapheme.len() {
                self.prefix.push(sum);
            }
        }
        true
    }

    fn measure_grapheme(
        &mut self,
        grapheme: &str,
        ascii: f64,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> Option<f64> {
        if let Some(&cached) = self.graphemes.get(grapheme) {
            return cached;
        }
        let mut single = String::with_capacity(grapheme.len() + 2);
        single.push('a');
        single.push_str(grapheme);
        single.push('a');
        let single_w = f64::from(f32::from(shaped(&single))) - 2.0 * ascii;

        let mut doubled = String::with_capacity(grapheme.len() * 2 + 2);
        doubled.push('a');
        doubled.push_str(grapheme);
        doubled.push_str(grapheme);
        doubled.push('a');
        let doubled_w = f64::from(f32::from(shaped(&doubled))) - 2.0 * ascii;

        let valid = single_w >= -ADVANCE_TOLERANCE
            && (doubled_w - 2.0 * single_w).abs() <= ADVANCE_TOLERANCE * 2.0;
        let result = valid.then_some(single_w.max(0.0));
        if self.graphemes.len() >= MAX_CACHED_GRAPHEMES {
            self.graphemes.clear();
        }
        self.graphemes.insert(grapheme.into(), result);
        result
    }

    /// Measure the characters in `unmeasured`, several to a shaping call.
    fn measure_new(
        &mut self,
        shaped: &mut impl FnMut(&str) -> Pixels,
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) {
        let mut new = std::mem::take(&mut self.unmeasured);
        new.sort_unstable();
        new.dedup();
        for batch in new.chunks(BATCH_CHARS) {
            if !self.measure_batch(batch, glyph_starts) {
                for &c in batch {
                    self.measure_alone(c, shaped);
                }
            }
        }
        new.clear();
        self.unmeasured = new;
    }

    /// Measure every character of `batch` with two shaping calls (runs of 8 + flanked by ASCII).
    fn measure_batch(
        &mut self,
        batch: &[char],
        glyph_starts: &mut impl FnMut(&str) -> Vec<Pixels>,
    ) -> bool {
        let stride = RUN_CHARS + 1;
        let mut text = String::with_capacity(batch.len() * stride * 3);
        for (i, &c) in batch.iter().enumerate() {
            if i > 0 {
                text.push(' ');
            }
            text.extend(std::iter::repeat_n(c, RUN_CHARS));
        }
        let starts = glyph_starts(&text);
        let in_order = starts.windows(2).all(|pair| pair[0] <= pair[1]);
        if starts.len() != batch.len() * stride || !in_order {
            return false;
        }

        // Also check each character flanked by ASCII (`a<c>a`) in one batched shaping call.
        let mut flanked = String::with_capacity(batch.len() * 6);
        for (i, &c) in batch.iter().enumerate() {
            if i > 0 {
                flanked.push(' ');
            }
            flanked.push('a');
            flanked.push(c);
            flanked.push('a');
        }
        let flanked_starts = glyph_starts(&flanked);
        let flanked_valid = flanked_starts.len() == batch.len() * 4
            && flanked_starts.windows(2).all(|pair| pair[0] <= pair[1]);

        let ascii = self.ascii.unwrap_or(0.0);
        let at = |glyph: usize| f64::from(f32::from(starts[glyph]));
        for (i, &c) in batch.iter().enumerate() {
            let first = i * stride;
            let one = at(first + RUN_CHARS) - at(first + RUN_CHARS - 1);
            let run = at(first + RUN_CHARS) - at(first);
            let flanked_ok = if flanked_valid {
                let f = i * 4;
                let left_a = f64::from(f32::from(flanked_starts[f + 1]))
                    - f64::from(f32::from(flanked_starts[f]));
                let mid_c = f64::from(f32::from(flanked_starts[f + 2]))
                    - f64::from(f32::from(flanked_starts[f + 1]));
                let right_a = f64::from(f32::from(flanked_starts[f + 3]))
                    - f64::from(f32::from(flanked_starts[f + 2]));
                (left_a - ascii).abs() <= ADVANCE_TOLERANCE
                    && (right_a - ascii).abs() <= ADVANCE_TOLERANCE
                    && (mid_c - one).abs() <= ADVANCE_TOLERANCE
            } else {
                false
            };
            self.record(c, one, run, flanked_ok);
        }
        true
    }

    /// Measure `c` with shaping calls, on its own, as a run, and flanked by ASCII.
    fn measure_alone(&mut self, c: char, shaped: &mut impl FnMut(&str) -> Pixels) {
        let mut text = c.to_string();
        let one = f64::from(f32::from(shaped(&text)));
        text.extend(std::iter::repeat_n(c, RUN_CHARS - 1));
        let run = f64::from(f32::from(shaped(&text)));
        let ascii = self.ascii.unwrap_or(0.0);
        let mut flanked = String::with_capacity(c.len_utf8() + 2);
        flanked.push('a');
        flanked.push(c);
        flanked.push('a');
        let flanked_w = f64::from(f32::from(shaped(&flanked)));
        let flanked_ok = (flanked_w - (2.0 * ascii + one)).abs() <= ADVANCE_TOLERANCE;
        self.record(c, one, run, flanked_ok);
    }

    /// Record the advance of `c` from its width alone and as a run of `RUN_CHARS`.
    fn record(&mut self, c: char, one: f64, run: f64, flanked_ok: bool) {
        let count = RUN_CHARS as f64;
        let passed = one > 0.0 && (run - count * one).abs() <= ADVANCE_TOLERANCE;
        let entry = if !passed {
            CharAdvance::Ineligible
        } else {
            let advance = run / count;
            let ascii = self.ascii.unwrap_or(0.0);
            if flanked_ok && (advance - ascii).abs() <= ADVANCE_TOLERANCE {
                CharAdvance::Monospace(advance)
            } else if flanked_ok {
                CharAdvance::Isolated(advance)
            } else {
                CharAdvance::Checked(advance)
            }
        };
        self.others.insert(c, entry);
    }

    /// Whether lines of printable ASCII and tabs are measured correctly.
    fn passes_ascii_tabs_check(
        &mut self,
        line: &str,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> bool {
        if let Some(passed) = self.ascii_tabs_check {
            return passed;
        }
        let passed = self.matches_shaper(line, tab_stop, shaped);
        self.ascii_tabs_check = Some(passed);
        passed
    }

    /// Whether lines of verified monospace/isolated non-ASCII chars match the shaper.
    fn passes_monospace_chars_check(
        &mut self,
        line: &str,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> bool {
        if let Some(passed) = self.monospace_chars_check {
            return passed;
        }
        let passed = self.matches_shaper(line, tab_stop, shaped);
        self.monospace_chars_check = Some(passed);
        passed
    }

    /// Whether the summed width of `line` matches its shaped width, shaping it once per distinct
    /// text. The result does not depend on the wrap width.
    fn passes_line_check(
        &mut self,
        line: &str,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> bool {
        let mut hasher = DefaultHasher::new();
        line.hash(&mut hasher);
        let key = hasher.finish();
        if !self.checks.needs_check(key) {
            return self.checks.results[&key];
        }
        let passed = self.matches_shaper(line, tab_stop, shaped);
        self.checks.record(key, passed);
        passed
    }

    /// Whether the summed width of `line`, whose prefix sums are filled, equals its shaped width.
    fn matches_shaper(
        &self,
        line: &str,
        tab_stop: Pixels,
        shaped: &mut impl FnMut(&str) -> Pixels,
    ) -> bool {
        let summed = f32::from(self.view(tab_stop).width(0..line.len()));
        let actual = f32::from(shaped(line));
        (summed - actual).abs() <= LINE_TOLERANCE.max(actual * LINE_TOLERANCE_RATIO)
    }

    fn view(&self, tab_stop: Pixels) -> LineWidths<'_> {
        LineWidths {
            prefix: &self.prefix,
            tabs: &self.tabs,
            tab_stop: f64::from(f32::from(tab_stop)),
        }
    }
}

enum LineCheckKind {
    AsciiTabs,
    MonospaceOnly,
    PerLine,
}

/// What `CharWidths::sum_known` found in a line.
enum Summed {
    /// Every character has an advance, and the buffers are filled.
    Done(LineCheckKind),
    /// The line holds a character that must use grapheme fallback or be shaped.
    Ineligible,
    /// The line holds eligible characters that are not measured yet.
    Unmeasured,
}

/// Scripts where contextual joining, reordering, or bidi can change neighbor widths.
fn is_complex_script_char(c: char) -> bool {
    matches!(
        c,
        '\u{0590}'..='\u{08FF}'
            | '\u{0900}'..='\u{109F}'
            | '\u{1780}'..='\u{17FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFE}'
    )
}

/// Widths of the substrings of one line.
pub(super) struct LineWidths<'a> {
    prefix: &'a [f64],
    tabs: &'a [usize],
    tab_stop: f64,
}

/// Owned width snapshot for incremental wrapping of a single long line.
pub(super) struct OwnedLineWidths {
    prefix: Vec<f64>,
    tabs: Vec<usize>,
    tab_stop: f64,
}

impl OwnedLineWidths {
    pub(super) fn width(&self, range: Range<usize>) -> Pixels {
        LineWidths {
            prefix: &self.prefix,
            tabs: &self.tabs,
            tab_stop: self.tab_stop,
        }
        .width(range)
    }
}

impl LineWidths<'_> {
    pub(super) fn to_owned(&self) -> OwnedLineWidths {
        OwnedLineWidths {
            prefix: self.prefix.to_vec(),
            tabs: self.tabs.to_vec(),
            tab_stop: self.tab_stop,
        }
    }

    /// Width of `line[range]` measured as a string of its own, so tab stops count from `range.start`.
    pub(super) fn width(&self, range: Range<usize>) -> Pixels {
        let first = self.tabs.partition_point(|&tab| tab < range.start);
        let last = self.tabs.partition_point(|&tab| tab < range.end);
        let mut x = 0.0;
        let mut pos = range.start;
        for &tab in &self.tabs[first..last] {
            x += self.prefix[tab] - self.prefix[pos];
            x = next_tab_stop(x, self.tab_stop);
            pos = tab + 1;
        }
        x += self.prefix[range.end] - self.prefix[pos];
        px(x as f32)
    }
}

/// Lines already compared with the shaper, keyed by a hash of their text.
#[derive(Default)]
struct LineChecks {
    results: HashMap<u64, bool>,
}

impl LineChecks {
    /// Whether `line` must be compared with the shaper now. Always true for a line not seen before.
    fn needs_check(&self, key: u64) -> bool {
        !self.results.contains_key(&key)
    }

    fn record(&mut self, key: u64, passed: bool) {
        if self.results.len() >= MAX_CHECKED_LINES {
            self.results.clear();
        }
        self.results.insert(key, passed);
    }
}

/// Whether `c` is one grapheme cluster on its own that never combines with a neighbor.
///
/// A line made only of these characters is wrapped by summed widths. Everything else, such as
/// emoji, combining marks, and joining scripts, uses the grapheme or shaped path.
pub(super) fn is_fast_char(c: char) -> bool {
    matches!(
        c,
        '\u{0020}'..='\u{007E}'
            | '\u{0009}'
            | '\u{00A0}'..='\u{00AC}'
            | '\u{00AE}'..='\u{00FF}'
            | '\u{0100}'..='\u{024F}'
            | '\u{02B0}'..='\u{02FF}'
            | '\u{0391}'..='\u{03A1}'
            | '\u{03A3}'..='\u{03C9}'
            | '\u{0401}'
            | '\u{0410}'..='\u{044F}'
            | '\u{0451}'
            | '\u{1D00}'..='\u{1DBF}'
            | '\u{1E00}'..='\u{1EFF}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2010}'..='\u{2027}'
            | '\u{202F}'..='\u{203A}'
            | '\u{20A0}'..='\u{20CF}'
            | '\u{2100}'..='\u{214F}'
            | '\u{2190}'..='\u{21FF}'
            | '\u{2200}'..='\u{22FF}'
            | '\u{2500}'..='\u{259F}'
            | '\u{3000}'..='\u{3029}'
            | '\u{3030}'..='\u{303F}'
            | '\u{3041}'..='\u{3096}'
            | '\u{30A1}'..='\u{30FA}'
            | '\u{30FC}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7A3}'
            | '\u{FF01}'..='\u{FF60}'
            | '\u{FFE0}'..='\u{FFE6}'
    )
}
