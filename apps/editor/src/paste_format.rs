use std::ops::Range;

use gpui_kit::base::input::RopeExt as _;
use gpui_kit::component::input::{
    EditorState, PasteTransform, PasteTransformStep, PasteTransformer, Rope,
};

use crate::json5_format::{
    AfterContextScanner, LexicalContextScanner, LinePrefixSummary, PasteFormatStep,
    PasteFormatter,
};

const STEP_BYTES: usize = 512 * 1024;
const INDENT_WIDTH: usize = 2;

pub(crate) fn json5_paste_transformer(editor: &EditorState, pasted: String) -> PasteTransform {
    if editor.caret_count() != 1 {
        return PasteTransform::Unchanged(pasted);
    }
    if !pasted
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'{' | b'[' | b'}' | b']' | b',' | b':'))
    {
        return PasteTransform::Unchanged(pasted);
    }
    let rope = editor.text().clone();
    let range = editor.selected_range();
    let line_start = rope.line_start_offset(rope.offset_to_point(range.start).row);
    PasteTransform::Incremental(Box::new(Json5PasteTransformer::new(
        rope, range, line_start, pasted,
    )))
}

enum Phase {
    ScanBefore {
        pos: usize,
        before_end: usize,
        line_start: usize,
        after_start: usize,
        context: LexicalContextScanner,
        line_prefix: LinePrefixSummary,
        pasted: String,
    },
    ScanAfter {
        pos: usize,
        context: crate::json5_format::LexicalContext,
        line_prefix: LinePrefixSummary,
        after: AfterContextScanner,
        pasted: String,
    },
    Format(PasteFormatter),
}

struct Json5PasteTransformer {
    rope: Rope,
    phase: Option<Phase>,
}

impl Json5PasteTransformer {
    fn new(rope: Rope, range: Range<usize>, line_start: usize, pasted: String) -> Self {
        Self {
            rope,
            phase: Some(Phase::ScanBefore {
                pos: 0,
                before_end: range.start,
                line_start,
                after_start: range.end,
                context: LexicalContextScanner::new(),
                line_prefix: LinePrefixSummary::new(),
                pasted,
            }),
        }
    }
}

impl PasteTransformer for Json5PasteTransformer {
    fn step(&mut self) -> PasteTransformStep {
        let phase = self
            .phase
            .take()
            .expect("Json5PasteTransformer stepped after completion");
        match phase {
            Phase::ScanBefore {
                mut pos,
                before_end,
                line_start,
                after_start,
                mut context,
                mut line_prefix,
                pasted,
            } => {
                let batch_end = self
                    .rope
                    .ceil_char_boundary(pos.saturating_add(STEP_BYTES).min(before_end));
                for chunk in self.rope.slice(pos..batch_end).chunks() {
                    context.advance_str(chunk);
                    let chunk_end = pos + chunk.len();
                    if chunk_end > line_start {
                        let prefix_start = line_start.saturating_sub(pos);
                        line_prefix.advance_str(&chunk[prefix_start..], INDENT_WIDTH);
                    }
                    pos = chunk_end;
                }
                if pos < before_end {
                    self.phase = Some(Phase::ScanBefore {
                        pos,
                        before_end,
                        line_start,
                        after_start,
                        context,
                        line_prefix,
                        pasted,
                    });
                    return PasteTransformStep::Pending;
                }
                let context = context.finish();
                if context.in_string_or_comment {
                    return PasteTransformStep::Ready(pasted);
                }
                self.phase = Some(Phase::ScanAfter {
                    pos: after_start,
                    context,
                    line_prefix,
                    after: AfterContextScanner::new(),
                    pasted,
                });
                PasteTransformStep::Pending
            }
            Phase::ScanAfter {
                mut pos,
                context,
                line_prefix,
                mut after,
                pasted,
            } => {
                let total = self.rope.len();
                let batch_end = self
                    .rope
                    .ceil_char_boundary(pos.saturating_add(STEP_BYTES).min(total));
                let mut found = false;
                for chunk in self.rope.slice(pos..batch_end).chunks() {
                    pos += chunk.len();
                    if after.advance_str(chunk, INDENT_WIDTH) {
                        found = true;
                        break;
                    }
                }
                if !found && pos < total {
                    self.phase = Some(Phase::ScanAfter {
                        pos,
                        context,
                        line_prefix,
                        after,
                        pasted,
                    });
                    return PasteTransformStep::Pending;
                }
                let formatter = PasteFormatter::new(
                    context,
                    line_prefix,
                    after.finish(),
                    pasted,
                    INDENT_WIDTH,
                );
                self.phase = Some(Phase::Format(formatter));
                PasteTransformStep::Pending
            }
            Phase::Format(mut formatter) => match formatter.step(STEP_BYTES) {
                PasteFormatStep::Pending => {
                    self.phase = Some(Phase::Format(formatter));
                    PasteTransformStep::Pending
                }
                PasteFormatStep::Ready(formatted) => PasteTransformStep::Ready(formatted),
            },
        }
    }
}
