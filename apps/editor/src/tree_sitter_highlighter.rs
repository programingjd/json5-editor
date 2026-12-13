use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui_kit::base::input::{Diagnostic, DiagnosticSeverity, RopeExt};
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use ropey::Rope;

use crate::syntax_data::{DiagnosticData, SEMANTIC_NAMES};

#[derive(Default)]
pub(super) struct ParseSnapshot {
    pub revision: u32,
    pub version: u64,
    pub installing: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub folds: Vec<FoldRange>,
    /// Flat `[start, end, semantic, ...]` triplets owned directly from the worker.
    highlights: Vec<u32>,
    /// Flat `[at, matching, ...]` sorted pairs owned directly from the worker.
    brackets: Vec<u32>,
}

impl ParseSnapshot {
    pub fn install(
        &mut self,
        mut highlights: Vec<u32>,
        folds: &[u32],
        mut brackets: Vec<u32>,
        diagnostics: &str,
        text: &Rope,
    ) -> Result<(), String> {
        let diagnostics: Vec<DiagnosticData> =
            serde_json::from_str(diagnostics).map_err(|error| error.to_string())?;
        highlights.truncate(highlights.len() - highlights.len() % 3);
        self.highlights = highlights;
        self.folds = folds
            .chunks_exact(4)
            .map(|fold| {
                FoldRange::with_columns(
                    fold[0] as usize,
                    fold[1] as usize,
                    fold[2] as usize,
                    fold[3] as usize,
                )
            })
            .collect();
        brackets.truncate(brackets.len() - brackets.len() % 2);
        self.brackets = brackets;
        self.diagnostics = diagnostics
            .into_iter()
            .map(|diagnostic| {
                Diagnostic::new(
                    text.offset_to_position(diagnostic.start.min(text.len()))
                        ..text.offset_to_position(diagnostic.end.min(text.len())),
                    diagnostic.message,
                )
                .with_severity(DiagnosticSeverity::Error)
                .with_source("JSON5")
                .with_code(diagnostic.code)
            })
            .collect();
        self.version += 1;
        Ok(())
    }

    pub fn prepare_open(&mut self) {
        self.installing = true;
        self.revision = 0;
        self.highlights.clear();
        self.folds.clear();
        self.brackets.clear();
        self.diagnostics.clear();
    }

    pub fn matching_brackets(&self, cursor: usize) -> Option<[Range<usize>; 2]> {
        let count = self.brackets.len() / 2;
        [cursor.saturating_sub(1), cursor]
            .into_iter()
            .find_map(|offset| {
                let target = u32::try_from(offset).ok()?;
                let mut low = 0usize;
                let mut high = count;
                while low < high {
                    let mid = (low + high) / 2;
                    let at = self.brackets[mid * 2];
                    if at < target {
                        low = mid + 1;
                    } else {
                        high = mid;
                    }
                }
                if low < count && self.brackets[low * 2] == target {
                    let at = self.brackets[low * 2] as usize;
                    let matching = self.brackets[low * 2 + 1] as usize;
                    Some([at..at + 1, matching..matching + 1])
                } else {
                    None
                }
            })
    }

    fn adjust(&mut self, edit: InputEdit) {
        let delta = edit.new_end_byte as isize - edit.old_end_byte as isize;
        let mut write = 0usize;
        let mut read = 0usize;
        while read + 3 <= self.highlights.len() {
            let start = self.highlights[read] as usize;
            let end = self.highlights[read + 1] as usize;
            let semantic = self.highlights[read + 2];
            read += 3;
            if end <= edit.start_byte {
                self.highlights[write] = start as u32;
                self.highlights[write + 1] = end as u32;
                self.highlights[write + 2] = semantic;
                write += 3;
            } else if start >= edit.old_end_byte
                && let Some(new_start) = start.checked_add_signed(delta)
                && let Some(new_end) = end.checked_add_signed(delta)
                && let (Ok(s), Ok(e)) = (u32::try_from(new_start), u32::try_from(new_end))
            {
                self.highlights[write] = s;
                self.highlights[write + 1] = e;
                self.highlights[write + 2] = semantic;
                write += 3;
            }
        }
        self.highlights.truncate(write);
        self.brackets.clear();
        self.diagnostics.clear();
        self.version += 1;
    }
}

pub(super) type SyntaxEditHandler = Rc<dyn Fn(u32, InputEdit, &Rope)>;

pub(super) struct TreeSitterHighlighter {
    language: SharedString,
    snapshot: Rc<RefCell<ParseSnapshot>>,
    on_edit: Option<SyntaxEditHandler>,
}

impl TreeSitterHighlighter {
    pub(super) fn new(
        language: &str,
        snapshot: Rc<RefCell<ParseSnapshot>>,
        on_edit: Option<SyntaxEditHandler>,
    ) -> Option<Self> {
        (language == "json5").then(|| Self {
            language: language.into(),
            snapshot,
            on_edit,
        })
    }
}

impl InputHighlighter for TreeSitterHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn diagnostics(&self, _: &Rope) -> Option<Vec<Diagnostic>> {
        Some(self.snapshot.borrow().diagnostics.clone())
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        let Some(edit) = edit else {
            return;
        };
        let revision = {
            let mut snapshot = self.snapshot.borrow_mut();
            if snapshot.installing {
                return;
            }
            snapshot.adjust(edit);
            if self.on_edit.is_some() {
                snapshot.revision += 1;
            }
            snapshot.revision
        };
        if let Some(on_edit) = &self.on_edit {
            on_edit(revision, edit, text);
        }
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        for (edit, text) in edits {
            self.update(Some(*edit), text, folding, window, cx);
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let snapshot = self.snapshot.borrow();
        let count = snapshot.highlights.len() / 3;
        let mut low = 0usize;
        let mut high = count;
        while low < high {
            let mid = (low + high) / 2;
            if (snapshot.highlights[mid * 3 + 1] as usize) <= range.start {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let mut position = range.start;
        let mut runs = Vec::new();
        for index in low..count {
            let span_start = snapshot.highlights[index * 3] as usize;
            if span_start >= range.end {
                break;
            }
            let span_end = snapshot.highlights[index * 3 + 1] as usize;
            let semantic = snapshot.highlights[index * 3 + 2];
            let start = span_start.max(range.start);
            let end = span_end.min(range.end);
            if position < start {
                runs.push((position..start, HighlightStyle::default()));
            }
            let style = SEMANTIC_NAMES
                .get(semantic as usize)
                .and_then(|name| resolver.style(name))
                .unwrap_or_default();
            runs.push((start..end, style));
            position = end;
        }
        if position < range.end {
            runs.push((position..range.end, HighlightStyle::default()));
        }
        runs
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.snapshot.borrow().folds.clone()
    }

    fn fold_ranges_for_edit(&self, _: Range<usize>, _: &Rope) -> Vec<FoldRange> {
        // Unaffected candidates are shifted by the editor. The worker installs
        // the complete, current candidates when this revision finishes.
        Vec::new()
    }
}
