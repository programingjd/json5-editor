#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OffsetRun {
    view_start: usize,
    view_end: usize,
    source_start: usize,
    is_source: bool,
}

#[derive(Clone, Debug)]
struct OffsetMap {
    runs: Vec<OffsetRun>,
    end_source: usize,
}

impl OffsetMap {
    fn from_source(source: &str, width: usize) -> Self {
        let mut core = AutoIndentCore::new(RunMappedOutput::new(source.len()), 0, width);
        let done = core.step(source, usize::MAX);
        debug_assert!(done);
        let mapped = core.into_output();
        OffsetMap {
            runs: mapped.runs,
            end_source: mapped.end_source,
        }
    }

    fn get(&self, view_pos: usize) -> usize {
        let idx = self.runs.partition_point(|run| run.view_end <= view_pos);
        if let Some(run) = self.runs.get(idx) {
            if run.is_source {
                run.source_start + (view_pos - run.view_start)
            } else {
                run.source_start
            }
        } else {
            self.end_source
        }
    }

    fn apply_edit(
        &mut self,
        view_range: std::ops::Range<usize>,
        source_start: usize,
        source_end: usize,
        replacement_len: usize,
        old_view_len: usize,
    ) {
        let view_delta = replacement_len as isize - view_range.len() as isize;
        let source_delta = replacement_len as isize - (source_end - source_start) as isize;
        let adjust_source = |offset: usize| -> usize {
            if offset >= source_end {
                offset
                    .checked_add_signed(source_delta)
                    .unwrap_or(source_start)
            } else {
                source_start + replacement_len
            }
        };

        let mut next = Vec::with_capacity(self.runs.len() + 2);
        let push_run = |runs: &mut Vec<OffsetRun>, run: OffsetRun| {
            if run.view_start >= run.view_end {
                return;
            }
            if let Some(last) = runs.last_mut()
                && last.is_source == run.is_source
                && last.view_end == run.view_start
                && ((run.is_source
                    && last.source_start + (last.view_end - last.view_start) == run.source_start)
                    || (!run.is_source && last.source_start == run.source_start))
            {
                last.view_end = run.view_end;
                return;
            }
            runs.push(run);
        };

        // Prefix: indices < view_range.start keep their exact original mapping.
        for &run in &self.runs {
            if run.view_end <= view_range.start {
                push_run(&mut next, run);
            } else if run.view_start < view_range.start {
                push_run(
                    &mut next,
                    OffsetRun {
                        view_start: run.view_start,
                        view_end: view_range.start,
                        source_start: run.source_start,
                        is_source: run.is_source,
                    },
                );
                break;
            } else {
                break;
            }
        }

        // Replacement: [view_range.start .. view_range.start + replacement_len) maps 1:1 to source_start..
        if replacement_len > 0 {
            push_run(
                &mut next,
                OffsetRun {
                    view_start: view_range.start,
                    view_end: view_range.start + replacement_len,
                    source_start,
                    is_source: true,
                },
            );
        }

        // Suffix: original view indices > view_range.end shift by view_delta and adjust source.
        // Note: if replacement_len == 0 and view_range.end < old_view_len, original index
        // `view_range.start` must still map to `source_start` (matching the flat Vec<usize> logic
        // where `..=view_range.start` is kept before suffix starting at `view_range.end + 1`).
        let suffix_start_view = if replacement_len == 0 && view_range.end < old_view_len {
            push_run(
                &mut next,
                OffsetRun {
                    view_start: view_range.start,
                    view_end: view_range.start + 1,
                    source_start,
                    is_source: false,
                },
            );
            view_range.end + 1
        } else {
            view_range.end
        };

        let first_suffix = self
            .runs
            .partition_point(|run| run.view_end <= suffix_start_view);
        for &run in &self.runs[first_suffix..] {
            let orig_start = run.view_start.max(suffix_start_view);
            let orig_end = run.view_end;
            if orig_start >= orig_end {
                continue;
            }
            let new_v_start = orig_start.wrapping_add_signed(view_delta);
            let new_v_end = orig_end.wrapping_add_signed(view_delta);
            if run.is_source {
                let s0 = run.source_start + (orig_start - run.view_start);
                let s1 = run.source_start + (orig_end - run.view_start);
                if s0 >= source_end {
                    push_run(
                        &mut next,
                        OffsetRun {
                            view_start: new_v_start,
                            view_end: new_v_end,
                            source_start: adjust_source(s0),
                            is_source: true,
                        },
                    );
                } else if s1 <= source_end {
                    push_run(
                        &mut next,
                        OffsetRun {
                            view_start: new_v_start,
                            view_end: new_v_end,
                            source_start: source_start + replacement_len,
                            is_source: false,
                        },
                    );
                } else {
                    let split = source_end - s0;
                    push_run(
                        &mut next,
                        OffsetRun {
                            view_start: new_v_start,
                            view_end: new_v_start + split,
                            source_start: source_start + replacement_len,
                            is_source: false,
                        },
                    );
                    push_run(
                        &mut next,
                        OffsetRun {
                            view_start: new_v_start + split,
                            view_end: new_v_end,
                            source_start: adjust_source(source_end),
                            is_source: true,
                        },
                    );
                }
            } else {
                push_run(
                    &mut next,
                    OffsetRun {
                        view_start: new_v_start,
                        view_end: new_v_end,
                        source_start: adjust_source(run.source_start),
                        is_source: false,
                    },
                );
            }
        }

        self.end_source = if view_range.end >= old_view_len {
            source_start + replacement_len
        } else {
            adjust_source(self.end_source)
        };
        self.runs = next;
    }

    #[cfg(test)]
    fn to_vec(&self, view_len: usize) -> Vec<usize> {
        (0..=view_len).map(|i| self.get(i)).collect()
    }
}

struct RunMappedOutput {
    output: String,
    runs: Vec<OffsetRun>,
    end_source: usize,
}

impl RunMappedOutput {
    fn new(source_len: usize) -> Self {
        Self {
            output: String::with_capacity(source_len + source_len / 4),
            runs: Vec::with_capacity(source_len / 16 + 16),
            end_source: 0,
        }
    }

    fn push_run(&mut self, run: OffsetRun) {
        if run.view_start >= run.view_end {
            return;
        }
        if let Some(last) = self.runs.last_mut()
            && last.is_source == run.is_source
            && last.view_end == run.view_start
            && ((run.is_source
                && last.source_start + (last.view_end - last.view_start) == run.source_start)
                || (!run.is_source && last.source_start == run.source_start))
        {
            last.view_end = run.view_end;
            return;
        }
        self.runs.push(run);
    }
}

impl FormatOutput for RunMappedOutput {
    fn output(&self) -> &str {
        &self.output
    }

    fn append_source(&mut self, source: &str, range: std::ops::Range<usize>) {
        let v_start = self.output.len();
        self.output.push_str(&source[range.clone()]);
        let v_end = self.output.len();
        self.push_run(OffsetRun {
            view_start: v_start,
            view_end: v_end,
            source_start: range.start,
            is_source: true,
        });
        self.end_source = range.end;
    }

    fn push_virtual(&mut self, character: char, source_anchor: usize) {
        let v_start = self.output.len();
        self.output.push(character);
        let v_end = self.output.len();
        self.push_run(OffsetRun {
            view_start: v_start,
            view_end: v_end,
            source_start: source_anchor,
            is_source: false,
        });
        self.end_source = source_anchor;
    }

    fn push_indent(&mut self, depth: usize, width: usize, source_anchor: usize) {
        let spaces = depth.saturating_mul(width);
        if spaces == 0 {
            return;
        }
        let v_start = self.output.len();
        push_spaces(&mut self.output, spaces);
        let v_end = self.output.len();
        self.push_run(OffsetRun {
            view_start: v_start,
            view_end: v_end,
            source_start: source_anchor,
            is_source: false,
        });
        self.end_source = source_anchor;
    }

    fn trim_trailing_space(&mut self) {
        let trimmed = self.output.trim_end_matches([' ', '\t']).len();
        if trimmed == self.output.len() {
            return;
        }
        self.output.truncate(trimmed);
        while let Some(last) = self.runs.last_mut() {
            if last.view_start >= trimmed {
                self.end_source = last.source_start;
                self.runs.pop();
            } else if last.view_end > trimmed {
                self.end_source = if last.is_source {
                    last.source_start + (trimmed - last.view_start)
                } else {
                    last.source_start
                };
                last.view_end = trimmed;
                break;
            } else {
                break;
            }
        }
    }
}

#[allow(dead_code)]
pub(super) struct SourceProjection {
    source: String,
    view: String,
    width: usize,
    /// Lazily materialized on the first edit so file open pays zero offset-map cost.
    source_offsets: Option<OffsetMap>,
}

#[allow(dead_code)]
impl SourceProjection {
    pub(super) fn new(source: &str, width: usize) -> Self {
        Self::new_owned(source.to_owned(), width)
    }

    pub(super) fn new_owned(source: String, width: usize) -> Self {
        let view = auto_indent(&source, width);
        Self {
            source,
            view,
            width,
            source_offsets: None,
        }
    }

    pub(super) fn view(&self) -> &str {
        &self.view
    }

    pub(super) fn source(&self) -> &str {
        &self.source
    }

    /// Apply one editor-buffer edit to the corresponding range in the source.
    pub(super) fn apply_edit(&mut self, view_range: std::ops::Range<usize>, replacement: &str) {
        let old_view_len = self.view.len();
        let map = self
            .source_offsets
            .get_or_insert_with(|| OffsetMap::from_source(&self.source, self.width));
        let source_start = map.get(view_range.start);
        let source_end = map.get(view_range.end);
        self.source
            .replace_range(source_start..source_end, replacement);
        map.apply_edit(
            view_range.clone(),
            source_start,
            source_end,
            replacement.len(),
            old_view_len,
        );
        self.view.replace_range(view_range, replacement);
    }
}

fn push_spaces(output: &mut String, mut count: usize) {
    const SPACES: &str = "                                                                ";
    while count >= SPACES.len() {
        output.push_str(SPACES);
        count -= SPACES.len();
    }
    if count > 0 {
        output.push_str(&SPACES[..count]);
    }
}

#[allow(dead_code)]
pub(super) fn auto_indent(source: &str, width: usize) -> String {
    let mut core = AutoIndentCore::new(String::with_capacity(source.len() + source.len() / 4), 0, width);
    let done = core.step(source, usize::MAX);
    debug_assert!(done);
    core.into_output()
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LexicalContext {
    pub(super) depth: usize,
    pub(super) in_string_or_comment: bool,
}

pub(super) struct LexicalContextScanner {
    depth: usize,
    quote: Option<char>,
    escaped: bool,
    line_comment: bool,
    block_comment: bool,
    pending_slash: bool,
    pending_star: bool,
}

impl LexicalContextScanner {
    pub(super) fn new() -> Self {
        Self {
            depth: 0,
            quote: None,
            escaped: false,
            line_comment: false,
            block_comment: false,
            pending_slash: false,
            pending_star: false,
        }
    }

    pub(super) fn advance_char(&mut self, character: char) {
        if self.line_comment {
            if matches!(character, '\n' | '\r') {
                self.line_comment = false;
            }
            return;
        }
        if self.block_comment {
            if self.pending_star {
                if character == '/' {
                    self.pending_star = false;
                    self.block_comment = false;
                    return;
                }
                self.pending_star = character == '*';
                return;
            }
            if character == '*' {
                self.pending_star = true;
            }
            return;
        }
        if let Some(delimiter) = self.quote {
            if self.escaped {
                self.escaped = false;
            } else if character == '\\' {
                self.escaped = true;
            } else if character == delimiter {
                self.quote = None;
            }
            return;
        }
        if self.pending_slash {
            self.pending_slash = false;
            if character == '/' {
                self.line_comment = true;
                return;
            }
            if character == '*' {
                self.block_comment = true;
                return;
            }
        }
        if character == '/' {
            self.pending_slash = true;
        } else if character == '"' || character == '\'' {
            self.quote = Some(character);
        } else if character == '{' || character == '[' {
            self.depth += 1;
        } else if character == '}' || character == ']' {
            self.depth = self.depth.saturating_sub(1);
        }
    }

    #[allow(dead_code)]
    pub(super) fn advance_str(&mut self, chunk: &str) {
        for character in chunk.chars() {
            self.advance_char(character);
        }
    }

    pub(super) fn finish(self) -> LexicalContext {
        LexicalContext {
            depth: self.depth,
            in_string_or_comment: self.quote.is_some() || self.line_comment || self.block_comment,
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LinePrefixSummary {
    pub(super) all_whitespace: bool,
    pub(super) whitespace_spaces: usize,
    pub(super) trimmed_last: Option<char>,
}

#[allow(dead_code)]
impl LinePrefixSummary {
    pub(super) fn new() -> Self {
        Self {
            all_whitespace: true,
            whitespace_spaces: 0,
            trimmed_last: None,
        }
    }

    pub(super) fn advance_char(&mut self, character: char, width: usize) {
        if matches!(character, '\n' | '\r') {
            *self = Self::new();
            return;
        }
        if matches!(character, ' ' | '\t') {
            if self.all_whitespace {
                self.whitespace_spaces += if character == '\t' { width } else { 1 };
            }
        } else {
            self.all_whitespace = false;
            self.trimmed_last = Some(character);
        }
    }

    pub(super) fn advance_str(&mut self, chunk: &str, width: usize) {
        for character in chunk.chars() {
            self.advance_char(character, width);
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AfterContext {
    pub(super) first: Option<char>,
    pub(super) non_space: Option<char>,
    pub(super) leading_spaces: usize,
}

#[allow(dead_code)]
pub(super) struct AfterContextScanner {
    context: AfterContext,
}

#[allow(dead_code)]
impl AfterContextScanner {
    pub(super) fn new() -> Self {
        Self {
            context: AfterContext {
                first: None,
                non_space: None,
                leading_spaces: 0,
            },
        }
    }

    pub(super) fn advance_char(&mut self, character: char, width: usize) -> bool {
        if self.context.non_space.is_some() {
            return true;
        }
        if self.context.first.is_none() {
            self.context.first = Some(character);
        }
        if character == ' ' {
            self.context.leading_spaces += 1;
            false
        } else if character == '\t' {
            self.context.leading_spaces += width;
            false
        } else {
            self.context.non_space = Some(character);
            true
        }
    }

    pub(super) fn advance_str(&mut self, chunk: &str, width: usize) -> bool {
        for character in chunk.chars() {
            if self.advance_char(character, width) {
                return true;
            }
        }
        false
    }

    pub(super) fn finish(self) -> AfterContext {
        self.context
    }
}

struct StructureScanner {
    depth: usize,
    quote: Option<char>,
    escaped: bool,
    line_comment: bool,
    block_comment: bool,
    pending_slash: bool,
    pending_star: bool,
    pos: usize,
    first_non_ws: Option<char>,
    found: bool,
}

impl StructureScanner {
    fn new(depth: usize) -> Self {
        Self {
            depth,
            quote: None,
            escaped: false,
            line_comment: false,
            block_comment: false,
            pending_slash: false,
            pending_star: false,
            pos: 0,
            first_non_ws: None,
            found: false,
        }
    }

    fn step(&mut self, source: &str, max_bytes: usize) -> bool {
        let end = next_chunk_end(source, self.pos, max_bytes);
        for character in source[self.pos..end].chars() {
            if self.first_non_ws.is_none() && !character.is_whitespace() {
                self.first_non_ws = Some(character);
            }
            if self.line_comment {
                if matches!(character, '\n' | '\r') {
                    self.line_comment = false;
                }
                continue;
            }
            if self.block_comment {
                if self.pending_star {
                    if character == '/' {
                        self.pending_star = false;
                        self.block_comment = false;
                        continue;
                    }
                    self.pending_star = character == '*';
                    continue;
                }
                if character == '*' {
                    self.pending_star = true;
                }
                continue;
            }
            if let Some(delimiter) = self.quote {
                if self.escaped {
                    self.escaped = false;
                } else if character == '\\' {
                    self.escaped = true;
                } else if character == delimiter {
                    self.quote = None;
                }
                continue;
            }
            if self.pending_slash {
                self.pending_slash = false;
                if character == '/' {
                    self.line_comment = true;
                    continue;
                }
                if character == '*' {
                    self.block_comment = true;
                    continue;
                }
            }
            if character == '/' {
                self.pending_slash = true;
            } else if character == '"' || character == '\'' {
                self.quote = Some(character);
            } else if if self.depth == 0 {
                matches!(character, '{' | '[')
            } else {
                matches!(character, '{' | '[' | '}' | ']' | ',' | ':')
            } {
                self.found = true;
                self.pos = end;
                return true;
            }
        }
        self.pos = end;
        self.pos >= source.len()
    }
}

#[allow(dead_code)]
pub(super) enum PasteFormatStep {
    Pending,
    Ready(String),
}

enum PasteFormatPhase {
    Normalize {
        original: String,
        normalized: String,
        pos: usize,
        pending_cr: bool,
    },
    CheckStructure {
        original: Option<String>,
        normalized: String,
        scanner: StructureScanner,
    },
    Indent {
        had_cr: bool,
        first_non_ws: Option<char>,
        normalized: String,
        core: AutoIndentCore<String>,
    },
    Done(String),
}

#[allow(dead_code)]
pub(super) struct PasteFormatter {
    context: LexicalContext,
    line_prefix: LinePrefixSummary,
    after: AfterContext,
    width: usize,
    max_output_bytes: usize,
    phase: Option<PasteFormatPhase>,
}

#[allow(dead_code)]
impl PasteFormatter {
    pub(super) fn new(
        context: LexicalContext,
        line_prefix: LinePrefixSummary,
        after: AfterContext,
        pasted: String,
        width: usize,
    ) -> Self {
        let max_output_bytes = pasted
            .len()
            .saturating_mul(16)
            .clamp(64 * 1024, 128 * 1024 * 1024);
        let phase = if context.in_string_or_comment {
            PasteFormatPhase::Done(pasted)
        } else if pasted.as_bytes().contains(&b'\r') {
            let cap = pasted.len();
            PasteFormatPhase::Normalize {
                original: pasted,
                normalized: String::with_capacity(cap),
                pos: 0,
                pending_cr: false,
            }
        } else {
            PasteFormatPhase::CheckStructure {
                original: None,
                normalized: pasted,
                scanner: StructureScanner::new(context.depth),
            }
        };
        Self {
            context,
            line_prefix,
            after,
            width,
            max_output_bytes,
            phase: Some(phase),
        }
    }

    #[cfg(test)]
    fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    pub(super) fn step(&mut self, max_bytes: usize) -> PasteFormatStep {
        let mut remaining = max_bytes.max(1);
        while remaining > 0 {
            let phase = self.phase.take().expect("PasteFormatter stepped after completion");
            match phase {
                PasteFormatPhase::Done(result) => return PasteFormatStep::Ready(result),
                PasteFormatPhase::Normalize {
                    original,
                    mut normalized,
                    pos,
                    mut pending_cr,
                } => {
                    let end = next_chunk_end(&original, pos, remaining);
                    remaining = remaining.saturating_sub(end - pos);
                    for character in original[pos..end].chars() {
                        if pending_cr {
                            pending_cr = false;
                            if character == '\n' {
                                continue;
                            }
                        }
                        if character == '\r' {
                            normalized.push('\n');
                            pending_cr = true;
                        } else {
                            normalized.push(character);
                        }
                    }
                    if end >= original.len() {
                        self.phase = Some(PasteFormatPhase::CheckStructure {
                            original: Some(original),
                            normalized,
                            scanner: StructureScanner::new(self.context.depth),
                        });
                    } else {
                        self.phase = Some(PasteFormatPhase::Normalize {
                            original,
                            normalized,
                            pos: end,
                            pending_cr,
                        });
                        return PasteFormatStep::Pending;
                    }
                }
                PasteFormatPhase::CheckStructure {
                    original,
                    normalized,
                    mut scanner,
                } => {
                    let before = scanner.pos;
                    let finished = scanner.step(&normalized, remaining);
                    remaining = remaining.saturating_sub(scanner.pos - before);
                    if !finished {
                        self.phase = Some(PasteFormatPhase::CheckStructure {
                            original,
                            normalized,
                            scanner,
                        });
                        return PasteFormatStep::Pending;
                    }
                    if !scanner.found {
                        return PasteFormatStep::Ready(original.unwrap_or(normalized));
                    }
                    let cap = normalized.len() + normalized.len() / 4;
                    self.phase = Some(PasteFormatPhase::Indent {
                        had_cr: original.is_some(),
                        first_non_ws: scanner.first_non_ws,
                        normalized,
                        core: AutoIndentCore::new(
                            String::with_capacity(cap),
                            self.context.depth,
                            self.width,
                        ),
                    });
                }
                PasteFormatPhase::Indent {
                    had_cr,
                    first_non_ws,
                    normalized,
                    mut core,
                } => {
                    let finished = core.step(&normalized, remaining);
                    if core.output.output().len() > self.max_output_bytes {
                        return PasteFormatStep::Ready(normalized);
                    }
                    if !finished {
                        self.phase = Some(PasteFormatPhase::Indent {
                            had_cr,
                            first_non_ws,
                            normalized,
                            core,
                        });
                        return PasteFormatStep::Pending;
                    }
                    let formatted = finish_paste_formatting(
                        self.context,
                        self.line_prefix,
                        self.after,
                        self.width,
                        first_non_ws,
                        &normalized,
                        core.into_output(),
                    );
                    return PasteFormatStep::Ready(if !had_cr && formatted == normalized {
                        normalized
                    } else {
                        formatted
                    });
                }
            }
        }
        PasteFormatStep::Pending
    }
}

fn finish_paste_formatting(
    context: LexicalContext,
    line_prefix: LinePrefixSummary,
    after: AfterContext,
    width: usize,
    first_non_ws: Option<char>,
    normalized: &str,
    mut formatted: String,
) -> String {
    while formatted.ends_with('\n') {
        formatted.pop();
    }

    let starts_with_close = matches!(first_non_ws, Some('}' | ']'));
    let before_trimmed_last = line_prefix.trimmed_last;
    if !starts_with_close
        && ((before_trimmed_last == Some('{') && after.non_space == Some('}'))
            || (before_trimmed_last == Some('[') && after.non_space == Some(']')))
    {
        let inner = " ".repeat(context.depth.saturating_mul(width));
        let close = " ".repeat(
            context
                .depth
                .saturating_sub(1)
                .saturating_mul(width)
                .saturating_sub(after.leading_spaces),
        );
        formatted = format!("\n{inner}{formatted}\n{close}");
    } else {
        if normalized.ends_with('\n') && !matches!(after.first, Some('\n' | '\r')) {
            formatted.push('\n');
        }
        if !starts_with_close && matches!(before_trimmed_last, Some('{' | '[')) {
            let inner = " ".repeat(context.depth.saturating_mul(width));
            formatted = format!("\n{inner}{formatted}");
        } else if line_prefix.all_whitespace {
            let first_line_depth = if starts_with_close {
                context.depth.saturating_sub(1)
            } else {
                context.depth
            };
            let missing_spaces = first_line_depth
                .saturating_mul(width)
                .saturating_sub(line_prefix.whitespace_spaces);
            if missing_spaces > 0 {
                formatted.insert_str(0, &" ".repeat(missing_spaces));
            }
        }
    }

    formatted
}

#[allow(dead_code)]
pub(super) fn format_paste(
    before: impl Iterator<Item = char>,
    line_prefix: &str,
    after: impl Iterator<Item = char>,
    pasted: &str,
    width: usize,
) -> Option<String> {
    let mut context_scanner = LexicalContextScanner::new();
    for ch in before {
        context_scanner.advance_char(ch);
    }
    let context = context_scanner.finish();
    if context.in_string_or_comment {
        return None;
    }

    let mut prefix_summary = LinePrefixSummary::new();
    prefix_summary.advance_str(line_prefix, width);

    let mut after_scanner = AfterContextScanner::new();
    for ch in after {
        if after_scanner.advance_char(ch, width) {
            break;
        }
    }

    let mut formatter = PasteFormatter::new(
        context,
        prefix_summary,
        after_scanner.finish(),
        pasted.to_owned(),
        width,
    );
    match formatter.step(usize::MAX) {
        PasteFormatStep::Ready(formatted) => (formatted != pasted).then_some(formatted),
        PasteFormatStep::Pending => unreachable!("unbounded step must finish"),
    }
}

trait FormatOutput {
    fn output(&self) -> &str;
    fn append_source(&mut self, source: &str, range: std::ops::Range<usize>);
    fn push_virtual(&mut self, character: char, source_anchor: usize);
    fn trim_trailing_space(&mut self);

    fn push_indent(&mut self, depth: usize, width: usize, source_anchor: usize) {
        for _ in 0..depth.saturating_mul(width) {
            self.push_virtual(' ', source_anchor);
        }
    }
}

impl FormatOutput for String {
    fn output(&self) -> &str {
        self
    }

    fn append_source(&mut self, source: &str, range: std::ops::Range<usize>) {
        self.push_str(&source[range]);
    }

    fn push_virtual(&mut self, character: char, _source_anchor: usize) {
        self.push(character);
    }

    fn push_indent(&mut self, depth: usize, width: usize, _source_anchor: usize) {
        push_spaces(self, depth.saturating_mul(width));
    }

    fn trim_trailing_space(&mut self) {
        let trimmed = self.trim_end_matches([' ', '\t']).len();
        self.truncate(trimmed);
    }
}

#[cfg(test)]
struct MappedOutput {
    output: String,
    source_offsets: Vec<usize>,
}

#[cfg(test)]
impl MappedOutput {
    fn with_source_capacity(source_len: usize) -> Self {
        let output = String::with_capacity(source_len + source_len / 4);
        let mut source_offsets = Vec::with_capacity(output.capacity() + 1);
        source_offsets.push(0);
        Self {
            output,
            source_offsets,
        }
    }
}

#[cfg(test)]
impl FormatOutput for MappedOutput {
    fn output(&self) -> &str {
        &self.output
    }

    fn append_source(&mut self, source: &str, range: std::ops::Range<usize>) {
        self.source_offsets[self.output.len()] = range.start;
        self.output.push_str(&source[range.clone()]);
        self.source_offsets.extend(range.start + 1..=range.end);
    }

    fn push_virtual(&mut self, character: char, source_anchor: usize) {
        self.source_offsets[self.output.len()] = source_anchor;
        self.output.push(character);
        self.source_offsets
            .extend(std::iter::repeat_n(source_anchor, character.len_utf8()));
    }

    fn trim_trailing_space(&mut self) {
        while self.output.ends_with([' ', '\t']) {
            self.output.pop();
            self.source_offsets.pop();
        }
    }
}

#[cfg(test)]
fn auto_indent_with_map(
    source: &str,
    initial_depth: usize,
    width: usize,
) -> (String, Vec<usize>) {
    let mut core = AutoIndentCore::new(
        MappedOutput::with_source_capacity(source.len()),
        initial_depth,
        width,
    );
    let done = core.step(source, usize::MAX);
    debug_assert!(done);
    let mapped = core.into_output();
    (mapped.output, mapped.source_offsets)
}

enum PendingLookahead {
    AfterBlockComment {
        anchor: usize,
        scan_pos: usize,
        starts_with_ws: bool,
        has_newline: bool,
    },
    AfterOpenContainer {
        anchor: usize,
        scan_pos: usize,
        closer: char,
    },
    AfterComma {
        anchor: usize,
        scan_pos: usize,
    },
}

impl PendingLookahead {
    fn scan_pos_mut(&mut self) -> &mut usize {
        match self {
            Self::AfterBlockComment { scan_pos, .. }
            | Self::AfterOpenContainer { scan_pos, .. }
            | Self::AfterComma { scan_pos, .. } => scan_pos,
        }
    }

    fn step_whitespace(
        &mut self,
        source: &str,
        budget: usize,
    ) -> (usize, Option<Option<char>>) {
        let bytes = source.as_bytes();
        let mut scanned = 0usize;
        let mut pos = *self.scan_pos_mut();
        while pos < bytes.len() && scanned < budget {
            let b = bytes[pos];
            let (character, len) = if b < 0x80 {
                if !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
                    *self.scan_pos_mut() = pos;
                    return (scanned, Some(Some(b as char)));
                }
                (b as char, 1)
            } else {
                let character = source[pos..].chars().next().expect("valid utf8");
                if !character.is_whitespace() {
                    *self.scan_pos_mut() = pos;
                    return (scanned, Some(Some(character)));
                }
                (character, character.len_utf8())
            };
            if let Self::AfterBlockComment {
                anchor,
                starts_with_ws,
                has_newline,
                ..
            } = self
            {
                if pos == *anchor {
                    *starts_with_ws = true;
                }
                if character == '\n' {
                    *has_newline = true;
                }
            }
            pos += len;
            scanned += len;
        }
        *self.scan_pos_mut() = pos;
        if pos >= bytes.len() {
            (scanned, Some(None))
        } else {
            (scanned, None)
        }
    }
}

struct AutoIndentCore<O> {
    output: O,
    pos: usize,
    depth: usize,
    width: usize,
    quote: Option<char>,
    escaped: bool,
    line_comment: bool,
    block_comment: bool,
    prev_was_whitespace: bool,
    pending_lookahead: Option<PendingLookahead>,
}

impl<O: FormatOutput> AutoIndentCore<O> {
    fn new(output: O, initial_depth: usize, width: usize) -> Self {
        Self {
            output,
            pos: 0,
            depth: initial_depth,
            width,
            quote: None,
            escaped: false,
            line_comment: false,
            block_comment: false,
            prev_was_whitespace: false,
            pending_lookahead: None,
        }
    }

    fn apply_lookahead(&mut self, lookahead: PendingLookahead, found: Option<char>) {
        let width = self.width;
        match lookahead {
            PendingLookahead::AfterBlockComment {
                anchor,
                starts_with_ws,
                has_newline,
                ..
            } => {
                if found.is_some() {
                    if has_newline {
                        self.output.push_virtual('\n', anchor);
                        self.output.push_indent(self.depth, width, anchor);
                    } else if starts_with_ws {
                        self.output.push_virtual(' ', anchor);
                    }
                }
            }
            PendingLookahead::AfterOpenContainer { anchor, closer, .. } => {
                if found != Some(closer) {
                    self.output.push_virtual('\n', anchor);
                    self.output.push_indent(self.depth, width, anchor);
                }
            }
            PendingLookahead::AfterComma { anchor, .. } => {
                if found == Some('/') {
                    self.output.push_virtual(' ', anchor);
                } else {
                    self.output.push_virtual('\n', anchor);
                    self.output.push_indent(self.depth, width, anchor);
                }
            }
        }
    }

    fn step(&mut self, source: &str, max_bytes: usize) -> bool {
        let max_bytes = max_bytes.max(1);
        let mut work = 0usize;
        let width = self.width;
        let bytes = source.as_bytes();
        let len = bytes.len();
        while work < max_bytes && (self.pending_lookahead.is_some() || self.pos < len) {
            if let Some(mut lookahead) = self.pending_lookahead.take() {
                let remaining = max_bytes - work;
                let (scanned, result) = lookahead.step_whitespace(source, remaining);
                work += scanned;
                if let Some(found) = result {
                    let out_before = self.output.output().len();
                    self.apply_lookahead(lookahead, found);
                    work += self.output.output().len().saturating_sub(out_before);
                } else {
                    self.pending_lookahead = Some(lookahead);
                    return false;
                }
                continue;
            }

            let source_start = self.pos;
            let remaining = max_bytes - work;

            // Bulk fast paths for strings, comments, and plain tokens when budget allows.
            if let Some(delimiter) = self.quote {
                let delim = delimiter as u8;
                if !self.escaped {
                    // Each copied byte counts as 2 units of work (input + output).
                    let max_run = (remaining / 2).max(1);
                    let limit = source_start.saturating_add(max_run).min(len);
                    let mut i = source_start;
                    while i < limit {
                        let b = bytes[i];
                        if b == delim || b == b'\\' {
                            break;
                        }
                        i += 1;
                    }
                    // Ensure we didn't split a multi-byte UTF-8 character at `limit`.
                    if i == limit && i < len && !source.is_char_boundary(i) {
                        while i < len && !source.is_char_boundary(i) {
                            i += 1;
                        }
                    }
                    if i > source_start {
                        self.output.append_source(source, source_start..i);
                        self.pos = i;
                        work += (i - source_start) * 2;
                        continue;
                    }
                    // Stopped on `delim` or `\\` right at `source_start`.
                    if bytes[source_start] == delim {
                        self.output.append_source(source, source_start..source_start + 1);
                        self.quote = None;
                        self.pos = source_start + 1;
                        work += 2;
                        continue;
                    }
                    // Backslash: consume backslash (and escaped ASCII byte if budget permits).
                    self.output.append_source(source, source_start..source_start + 1);
                    self.escaped = true;
                    self.pos = source_start + 1;
                    work += 2;
                    continue;
                }
            } else if self.line_comment {
                let max_run = (remaining / 2).max(1);
                let limit = source_start.saturating_add(max_run).min(len);
                let mut i = source_start;
                while i < limit && bytes[i] != b'\n' {
                    i += 1;
                }
                if i == limit && i < len && !source.is_char_boundary(i) {
                    while i < len && !source.is_char_boundary(i) {
                        i += 1;
                    }
                }
                if i > source_start {
                    self.output.append_source(source, source_start..i);
                    self.pos = i;
                    work += (i - source_start) * 2;
                    continue;
                }
            } else if self.block_comment {
                let max_run = (remaining / 2).max(1);
                let limit = source_start.saturating_add(max_run).min(len);
                let mut i = source_start;
                while i < limit && bytes[i] != b'*' && bytes[i] != b'\n' {
                    i += 1;
                }
                if i == limit && i < len && !source.is_char_boundary(i) {
                    while i < len && !source.is_char_boundary(i) {
                        i += 1;
                    }
                }
                if i > source_start {
                    self.output.append_source(source, source_start..i);
                    self.pos = i;
                    work += (i - source_start) * 2;
                    continue;
                }
            }

            let first_byte = bytes[source_start];
            let (character, source_end) = if first_byte < 0x80 {
                (first_byte as char, source_start + 1)
            } else {
                let ch = source[source_start..].chars().next().expect("valid utf8");
                (ch, source_start + ch.len_utf8())
            };
            let rest = &source[source_end..];
            let next_byte = bytes.get(source_end).copied();
            let was_whitespace = self.prev_was_whitespace;
            self.prev_was_whitespace = false;
            let out_before = self.output.output().len();
            let mut next_pos = source_end;

            if self.line_comment {
                if character == '\n' {
                    self.output.trim_trailing_space();
                    self.output.append_source(source, source_start..source_end);
                    self.output.push_indent(self.depth, width, source_end);
                    self.line_comment = false;
                } else {
                    self.output.append_source(source, source_start..source_end);
                }
            } else if self.block_comment {
                if character == '*' && next_byte == Some(b'/') {
                    let comment_end = source_end + 1;
                    self.output.append_source(source, source_start..comment_end);
                    self.block_comment = false;
                    self.pending_lookahead = Some(PendingLookahead::AfterBlockComment {
                        anchor: comment_end,
                        scan_pos: comment_end,
                        starts_with_ws: false,
                        has_newline: false,
                    });
                    next_pos = comment_end;
                } else {
                    self.output.append_source(source, source_start..source_end);
                    if character == '\n' {
                        let target = self.depth.saturating_mul(width);
                        let existing = rest
                            .bytes()
                            .take(target)
                            .take_while(|&byte| byte == b' ')
                            .count();
                        work += existing;
                        if target > existing {
                            self.output.push_indent(target - existing, 1, source_end);
                        }
                    }
                }
            } else if let Some(delimiter) = self.quote {
                self.output.append_source(source, source_start..source_end);
                if self.escaped {
                    self.escaped = false;
                } else if character == '\\' {
                    self.escaped = true;
                } else if character == delimiter {
                    self.quote = None;
                }
            } else if character == '/' && next_byte == Some(b'/') {
                self.output.trim_trailing_space();
                if self.output.output().ends_with('\n') {
                    self.output.push_indent(self.depth, width, source_start);
                } else if !self.output.output().is_empty() {
                    self.output.push_virtual(' ', source_start);
                }
                let comment_start_end = source_end + 1;
                self.output
                    .append_source(source, source_start..comment_start_end);
                self.line_comment = true;
                next_pos = comment_start_end;
            } else if character == '/' && next_byte == Some(b'*') {
                self.output.trim_trailing_space();
                if self.output.output().ends_with('\n') {
                    self.output.push_indent(self.depth, width, source_start);
                } else if !self.output.output().is_empty() {
                    self.output.push_virtual(' ', source_start);
                }
                let comment_start_end = source_end + 1;
                self.output
                    .append_source(source, source_start..comment_start_end);
                self.block_comment = true;
                next_pos = comment_start_end;
            } else if character == '"' || character == '\'' {
                self.output.append_source(source, source_start..source_end);
                self.quote = Some(character);
            } else if first_byte < 0x80
                && matches!(first_byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
            {
                let limit = source_start.saturating_add(remaining).min(len);
                let mut i = source_end;
                while i < limit
                    && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
                {
                    i += 1;
                }
                self.prev_was_whitespace = true;
                next_pos = i;
            } else if first_byte >= 0x80 && character.is_whitespace() {
                // Whitespace outside strings and comments is supplied by the
                // formatting rules below.
                self.prev_was_whitespace = true;
            } else if character == '{' || character == '[' {
                self.output.append_source(source, source_start..source_end);
                self.depth += 1;
                self.pending_lookahead = Some(PendingLookahead::AfterOpenContainer {
                    anchor: source_end,
                    scan_pos: source_end,
                    closer: if character == '{' { '}' } else { ']' },
                });
            } else if character == '}' || character == ']' {
                self.depth = self.depth.saturating_sub(1);
                self.output.trim_trailing_space();
                let out = self.output.output();
                if !out.ends_with('\n')
                    && !out.is_empty()
                    && !matches!(out.as_bytes().last(), Some(b'{' | b'['))
                {
                    self.output.push_virtual('\n', source_start);
                }
                if self.output.output().ends_with('\n') {
                    self.output.push_indent(self.depth, width, source_start);
                }
                self.output.append_source(source, source_start..source_end);
            } else if character == ',' {
                self.output.trim_trailing_space();
                self.output.append_source(source, source_start..source_end);
                self.pending_lookahead = Some(PendingLookahead::AfterComma {
                    anchor: source_end,
                    scan_pos: source_end,
                });
            } else if character == ':' {
                self.output.trim_trailing_space();
                self.output.append_source(source, source_start..source_end);
                self.output.push_virtual(' ', source_end);
            } else {
                if was_whitespace
                    && self.output.output().chars().last().is_some_and(|previous| {
                        (is_word(previous) && is_word(character))
                            || (previous == '/' && matches!(character, '/' | '*'))
                    })
                {
                    self.output.push_virtual(' ', source_start);
                }
                if first_byte < 0x80
                    && matches!(
                        first_byte,
                        b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' | b'.' | b'-' | b'+'
                    )
                {
                    let max_run = (remaining / 2).max(1);
                    let limit = source_start.saturating_add(max_run).min(len);
                    let mut i = source_end;
                    while i < limit
                        && matches!(
                            bytes[i],
                            b'0'..=b'9'
                                | b'a'..=b'z'
                                | b'A'..=b'Z'
                                | b'_'
                                | b'$'
                                | b'.'
                                | b'-'
                                | b'+'
                        )
                    {
                        i += 1;
                    }
                    self.output.append_source(source, source_start..i);
                    next_pos = i;
                } else {
                    self.output.append_source(source, source_start..source_end);
                }
            }

            self.pos = next_pos;
            work += (next_pos - source_start) + self.output.output().len().saturating_sub(out_before);
        }

        if self.pos >= len && self.pending_lookahead.is_none() {
            self.output.trim_trailing_space();
            true
        } else {
            false
        }
    }

    fn into_output(self) -> O {
        self.output
    }
}

fn next_chunk_end(text: &str, start: usize, max_bytes: usize) -> usize {
    if start >= text.len() {
        return text.len();
    }
    let mut end = start.saturating_add(max_bytes.max(1)).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    end
}

#[allow(dead_code)]
pub(super) fn compact(source: &str) -> String {
    let characters: Vec<char> = source.chars().collect();
    let mut output = String::with_capacity(source.len());
    let mut ix = 0usize;
    let mut quote = None;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;

    while ix < characters.len() {
        let character = characters[ix];
        let next = characters.get(ix + 1).copied();

        if line_comment {
            if character == '\n' {
                output.push('\n');
                line_comment = false;
            } else {
                output.push(character);
            }
        } else if block_comment {
            output.push(character);
            if character == '*' && next == Some('/') {
                output.push('/');
                ix += 1;
                block_comment = false;
            }
        } else if let Some(delimiter) = quote {
            output.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == delimiter {
                quote = None;
            }
        } else if character == '/' && next == Some('/') {
            output.push_str("//");
            ix += 1;
            line_comment = true;
        } else if character == '/' && next == Some('*') {
            output.push_str("/*");
            ix += 1;
            block_comment = true;
        } else if character == '"' || character == '\'' {
            output.push(character);
            quote = Some(character);
        } else if character.is_whitespace() {
            if characters.get(ix + 1).copied().is_some_and(is_word)
                && output.chars().last().is_some_and(is_word)
                && !output.ends_with(' ')
            {
                output.push(' ');
            }
        } else {
            output.push(character);
        }
        ix += 1;
    }

    output.trim().to_owned()
}

#[allow(dead_code)] // The gallery editor does not have a file-save action yet.
pub(super) fn format_for_save(source: &str, strip_indentation: bool) -> String {
    if strip_indentation {
        compact(source)
    } else {
        source.to_owned()
    }
}

fn is_word(character: char) -> bool {
    character.is_alphanumeric() || matches!(character, '_' | '$')
}

#[allow(dead_code)]
fn contains_line_break(text: &str) -> bool {
    text.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

#[allow(dead_code)]
fn snap_char_boundary(text: &str, index: usize) -> usize {
    let mut clamped = index.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    clamped
}

#[allow(dead_code)]
struct OffsetTracker {
    target: usize,
    mapped: Option<usize>,
    last_source_end: usize,
    last_output_end: usize,
}

#[allow(dead_code)]
impl OffsetTracker {
    fn new(target: usize) -> Self {
        Self {
            target,
            mapped: None,
            last_source_end: 0,
            last_output_end: 0,
        }
    }

    fn on_append_source(&mut self, source: &str, range: &std::ops::Range<usize>, output_len: usize) {
        if self.mapped.is_some() {
            return;
        }
        if self.target <= range.end {
            let mapped = if self.target < range.start {
                let before = &source[self.last_source_end..self.target];
                let after = &source[self.target..range.start];
                if self.last_source_end > 0
                    && !contains_line_break(before)
                    && contains_line_break(after)
                {
                    self.last_output_end
                } else {
                    output_len
                }
            } else {
                output_len + (self.target - range.start)
            };
            self.mapped = Some(mapped);
        }
        self.last_source_end = range.end;
        self.last_output_end = output_len + range.len();
    }

    fn on_truncate(&mut self, len: usize) {
        self.last_output_end = self.last_output_end.min(len);
        if let Some(mapped) = &mut self.mapped {
            *mapped = (*mapped).min(len);
        }
    }

    fn finish(self, output_len: usize) -> usize {
        self.mapped.unwrap_or(output_len).min(output_len)
    }
}

#[allow(dead_code)]
struct SelectionTrackingOutput {
    output: String,
    start: OffsetTracker,
    end: OffsetTracker,
}

#[allow(dead_code)]
impl SelectionTrackingOutput {
    fn with_source_capacity(source: &str, selection: std::ops::Range<usize>) -> Self {
        let len = source.len();
        let clamped_start = snap_char_boundary(source, selection.start.min(len));
        let clamped_end = snap_char_boundary(source, selection.end.min(len));
        let (start, end) = if clamped_start <= clamped_end {
            (clamped_start, clamped_end)
        } else {
            (clamped_end, clamped_start)
        };
        Self {
            output: String::with_capacity(len + len / 4),
            start: OffsetTracker::new(start),
            end: OffsetTracker::new(end),
        }
    }
}

impl FormatOutput for SelectionTrackingOutput {
    fn output(&self) -> &str {
        &self.output
    }

    fn append_source(&mut self, source: &str, range: std::ops::Range<usize>) {
        let output_len = self.output.len();
        self.start.on_append_source(source, &range, output_len);
        self.end.on_append_source(source, &range, output_len);
        self.output.push_str(&source[range]);
    }

    fn push_virtual(&mut self, character: char, _source_anchor: usize) {
        self.output.push(character);
    }

    fn push_indent(&mut self, depth: usize, width: usize, _source_anchor: usize) {
        push_spaces(&mut self.output, depth.saturating_mul(width));
    }

    fn trim_trailing_space(&mut self) {
        let trimmed = self.output.trim_end_matches([' ', '\t']).len();
        self.output.truncate(trimmed);
        self.start.on_truncate(trimmed);
        self.end.on_truncate(trimmed);
    }
}

#[allow(dead_code)]
pub(super) fn auto_indent_with_selection(
    source: &str,
    width: usize,
    selection: std::ops::Range<usize>,
) -> (String, std::ops::Range<usize>) {
    let mut core = AutoIndentCore::new(
        SelectionTrackingOutput::with_source_capacity(source, selection),
        0,
        width,
    );
    let done = core.step(source, usize::MAX);
    debug_assert!(done);
    let tracked = core.into_output();
    let len = tracked.output.len();
    let mapped_start = tracked.start.finish(len);
    let mapped_end = tracked.end.finish(len);
    let ordered = if mapped_start <= mapped_end {
        mapped_start..mapped_end
    } else {
        mapped_end..mapped_start
    };
    (tracked.output, ordered)
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum JsonTokenShape {
    Punct(u8),
    String,
    Word,
}

#[derive(Clone, Copy)]
#[allow(dead_code)]
struct TokenSpan {
    shape: JsonTokenShape,
    start: usize,
    end: usize,
}

#[allow(dead_code)]
fn skip_json5_trivia(source: &str, mut pos: usize) -> usize {
    let bytes = source.as_bytes();
    while pos < source.len() {
        if bytes[pos] == b'/' && bytes.get(pos + 1) == Some(&b'/') {
            pos += 2;
            while pos < source.len() {
                let ch = source[pos..].chars().next().expect("valid utf8");
                pos += ch.len_utf8();
                if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                    break;
                }
            }
            continue;
        }
        if bytes[pos] == b'/' && bytes.get(pos + 1) == Some(&b'*') {
            pos += 2;
            while pos < source.len() {
                if bytes[pos] == b'*' && bytes.get(pos + 1) == Some(&b'/') {
                    pos += 2;
                    break;
                }
                let ch = source[pos..].chars().next().expect("valid utf8");
                pos += ch.len_utf8();
            }
            continue;
        }
        let ch = source[pos..].chars().next().expect("valid utf8");
        if ch.is_whitespace() || ch == '\u{FEFF}' {
            pos += ch.len_utf8();
            continue;
        }
        break;
    }
    pos
}

#[allow(dead_code)]
fn scan_quoted_string(source: &str, start: usize, quote: u8) -> usize {
    let bytes = source.as_bytes();
    let mut pos = start + 1;
    while pos < source.len() {
        if bytes[pos] == b'\\' {
            pos += 1;
            if pos < source.len() {
                let ch = source[pos..].chars().next().expect("valid utf8");
                pos += ch.len_utf8();
            }
            continue;
        }
        if bytes[pos] == quote {
            return pos + 1;
        }
        let ch = source[pos..].chars().next().expect("valid utf8");
        pos += ch.len_utf8();
    }
    source.len()
}

#[allow(dead_code)]
fn next_json5_token(source: &str, cursor: &mut usize) -> Option<TokenSpan> {
    let bytes = source.as_bytes();
    loop {
        let start = skip_json5_trivia(source, *cursor);
        if start >= source.len() {
            *cursor = source.len();
            return None;
        }
        let byte = bytes[start];
        if matches!(byte, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            let end = start + 1;
            *cursor = end;
            if byte == b',' {
                let next = skip_json5_trivia(source, end);
                if matches!(bytes.get(next), Some(b'}' | b']')) {
                    continue;
                }
            }
            return Some(TokenSpan {
                shape: JsonTokenShape::Punct(byte),
                start,
                end,
            });
        }
        if matches!(byte, b'"' | b'\'') {
            let end = scan_quoted_string(source, start, byte);
            *cursor = end;
            return Some(TokenSpan {
                shape: JsonTokenShape::String,
                start,
                end,
            });
        }
        let mut end = start;
        while end < source.len() {
            let b = bytes[end];
            if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',' | b'"' | b'\'')
                || (b == b'/' && matches!(bytes.get(end + 1), Some(b'/' | b'*')))
            {
                break;
            }
            let ch = source[end..].chars().next().expect("valid utf8");
            if ch.is_whitespace() || ch == '\u{FEFF}' {
                break;
            }
            end += ch.len_utf8();
        }
        if end == start {
            let ch = source[start..].chars().next().expect("valid utf8");
            end = start + ch.len_utf8();
        }
        *cursor = end;
        return Some(TokenSpan {
            shape: JsonTokenShape::Word,
            start,
            end,
        });
    }
}

#[allow(dead_code)]
fn next_json_token(source: &str, cursor: &mut usize) -> Option<TokenSpan> {
    let bytes = source.as_bytes();
    let mut start = *cursor;
    while start < source.len() {
        let ch = source[start..].chars().next().expect("valid utf8");
        if ch.is_whitespace() {
            start += ch.len_utf8();
        } else {
            break;
        }
    }
    if start >= source.len() {
        *cursor = source.len();
        return None;
    }
    let byte = bytes[start];
    if matches!(byte, b'{' | b'}' | b'[' | b']' | b':' | b',') {
        let end = start + 1;
        *cursor = end;
        return Some(TokenSpan {
            shape: JsonTokenShape::Punct(byte),
            start,
            end,
        });
    }
    if byte == b'"' {
        let end = scan_quoted_string(source, start, b'"');
        *cursor = end;
        return Some(TokenSpan {
            shape: JsonTokenShape::String,
            start,
            end,
        });
    }
    let mut end = start;
    while end < source.len() {
        let b = bytes[end];
        if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',' | b'"') {
            break;
        }
        let ch = source[end..].chars().next().expect("valid utf8");
        if ch.is_whitespace() {
            break;
        }
        end += ch.len_utf8();
    }
    *cursor = end;
    Some(TokenSpan {
        shape: JsonTokenShape::Word,
        start,
        end,
    })
}

#[allow(dead_code)]
fn tokens_compatible(old: JsonTokenShape, new: JsonTokenShape) -> bool {
    match (old, new) {
        (JsonTokenShape::Punct(a), JsonTokenShape::Punct(b)) => a == b,
        (JsonTokenShape::String, JsonTokenShape::String) => true,
        (JsonTokenShape::Word, JsonTokenShape::String | JsonTokenShape::Word) => true,
        _ => false,
    }
}

#[allow(dead_code)]
fn write_char_encoded_len(ch: char) -> usize {
    if matches!(ch, '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}') {
        2
    } else if ch < ' ' {
        6
    } else {
        ch.len_utf8()
    }
}

#[allow(dead_code)]
fn map_json5_string_offset(old_tok: &str, new_tok: &str, rel: usize) -> usize {
    if old_tok.len() < 2 || new_tok.len() < 2 {
        return rel.min(new_tok.len());
    }
    let old_content = &old_tok[1..old_tok.len() - 1];
    let content_rel = rel.saturating_sub(1);
    let max_new = new_tok.len() - 1;
    let mut old_i = 0usize;
    let mut new_i = 1usize;

    while old_i < old_content.len() {
        if content_rel <= old_i {
            return snap_char_boundary(new_tok, new_i.min(max_new));
        }
        let ch = old_content[old_i..].chars().next().expect("valid utf8");
        if ch != '\\' {
            let elem_old_end = old_i + ch.len_utf8();
            let new_len = write_char_encoded_len(ch);
            if content_rel < elem_old_end {
                return snap_char_boundary(new_tok, new_i.min(max_new));
            }
            old_i = elem_old_end;
            new_i += new_len;
            continue;
        }
        let after_slash = old_i + 1;
        if after_slash >= old_content.len() {
            break;
        }
        let escaped = old_content[after_slash..].chars().next().expect("valid utf8");
        let after_escaped = after_slash + escaped.len_utf8();
        let (elem_old_end, new_len) = match escaped {
            'u' => {
                let mut end = after_escaped;
                for _ in 0..4 {
                    if let Some(digit) = old_content[end..]
                        .chars()
                        .next()
                        .filter(char::is_ascii_hexdigit)
                    {
                        end += digit.len_utf8();
                    } else {
                        break;
                    }
                }
                (end, 6)
            }
            'x' => {
                let mut end = after_escaped;
                for _ in 0..2 {
                    if let Some(digit) = old_content[end..]
                        .chars()
                        .next()
                        .filter(char::is_ascii_hexdigit)
                    {
                        end += digit.len_utf8();
                    } else {
                        break;
                    }
                }
                (end, 6)
            }
            '\'' | '"' | '\\' | '/' => (after_escaped, write_char_encoded_len(escaped)),
            'b' | 'f' | 'n' | 'r' | 't' => (after_escaped, 2),
            'v' => (after_escaped, 6),
            '0' if !old_content[after_escaped..]
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_digit()) =>
            {
                (after_escaped, 6)
            }
            '\n' | '\u{2028}' | '\u{2029}' => (after_escaped, 0),
            '\r' => {
                let end = if old_content.as_bytes().get(after_escaped) == Some(&b'\n') {
                    after_escaped + 1
                } else {
                    after_escaped
                };
                (end, 0)
            }
            other => (after_escaped, write_char_encoded_len(other)),
        };
        if content_rel < elem_old_end {
            return snap_char_boundary(new_tok, new_i.min(max_new));
        }
        old_i = elem_old_end;
        new_i += new_len;
    }

    snap_char_boundary(new_tok, new_i.min(max_new))
}

#[allow(dead_code)]
fn map_token_offset(
    old_source: &str,
    new_source: &str,
    old_tok: TokenSpan,
    new_tok: TokenSpan,
    target: usize,
) -> usize {
    if target <= old_tok.start {
        return new_tok.start;
    }
    if target >= old_tok.end {
        return new_tok.end;
    }
    let rel = target - old_tok.start;
    let old_str = &old_source[old_tok.start..old_tok.end];
    let new_str = &new_source[new_tok.start..new_tok.end];
    if old_str == new_str {
        return new_tok.start + rel;
    }
    let mapped_rel = match (old_tok.shape, new_tok.shape) {
        (JsonTokenShape::Word, JsonTokenShape::String) => {
            (1 + rel).min(new_str.len().saturating_sub(1))
        }
        (JsonTokenShape::String, JsonTokenShape::String) => {
            map_json5_string_offset(old_str, new_str, rel)
        }
        (JsonTokenShape::Word, JsonTokenShape::Word) => {
            if old_str.strip_prefix('+') == Some(new_str) {
                rel.saturating_sub(1)
            } else if new_str.starts_with('0') && old_str.starts_with('.') {
                rel + 1
            } else if old_str.starts_with("-.") && new_str.starts_with("-0.") {
                if rel == 0 { 0 } else { rel + 1 }
            } else if let Some(rest) = old_str.strip_prefix("+.")
                && new_str.starts_with("0.")
                && new_str[1..] == *rest
            {
                rel.max(1)
            } else {
                (rel.saturating_mul(new_str.len())) / old_str.len().max(1)
            }
        }
        _ => rel.min(new_str.len()),
    };
    snap_char_boundary(new_source, new_tok.start + mapped_rel.min(new_str.len()))
}

#[allow(dead_code)]
struct ConversionSlot {
    target: usize,
    mapped: Option<usize>,
}

#[allow(dead_code)]
impl ConversionSlot {
    fn new(target: usize) -> Self {
        Self {
            target,
            mapped: None,
        }
    }

    fn resolve(
        &mut self,
        old_source: &str,
        new_source: &str,
        old_tok: TokenSpan,
        new_tok: TokenSpan,
        has_prev: bool,
        prev_old_end: usize,
        prev_new_end: usize,
    ) {
        if self.mapped.is_some() || self.target > old_tok.end {
            return;
        }
        let mapped = if self.target < old_tok.start {
            let before = &old_source[prev_old_end..self.target];
            let after = &old_source[self.target..old_tok.start];
            if has_prev && !contains_line_break(before) && contains_line_break(after) {
                prev_new_end
            } else {
                new_tok.start
            }
        } else {
            map_token_offset(old_source, new_source, old_tok, new_tok, self.target)
        };
        self.mapped = Some(snap_char_boundary(new_source, mapped));
    }
}

#[allow(dead_code)]
pub(super) fn map_json5_to_json_selection(
    json5: &str,
    json: &str,
    selection: std::ops::Range<usize>,
) -> std::ops::Range<usize> {
    let clamped_start = snap_char_boundary(json5, selection.start.min(json5.len()));
    let clamped_end = snap_char_boundary(json5, selection.end.min(json5.len()));
    let (target_start, target_end) = if clamped_start <= clamped_end {
        (clamped_start, clamped_end)
    } else {
        (clamped_end, clamped_start)
    };
    let mut start_slot = ConversionSlot::new(target_start);
    let mut end_slot = ConversionSlot::new(target_end);

    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    let mut has_prev = false;
    let mut prev_old_end = 0usize;
    let mut prev_new_end = 0usize;
    let mut diverged = false;

    loop {
        match (
            next_json5_token(json5, &mut old_cursor),
            next_json_token(json, &mut new_cursor),
        ) {
            (Some(old_tok), Some(new_tok)) if tokens_compatible(old_tok.shape, new_tok.shape) => {
                start_slot.resolve(
                    json5,
                    json,
                    old_tok,
                    new_tok,
                    has_prev,
                    prev_old_end,
                    prev_new_end,
                );
                end_slot.resolve(
                    json5,
                    json,
                    old_tok,
                    new_tok,
                    has_prev,
                    prev_old_end,
                    prev_new_end,
                );
                if start_slot.mapped.is_some() && end_slot.mapped.is_some() {
                    break;
                }
                has_prev = true;
                prev_old_end = old_tok.end;
                prev_new_end = new_tok.end;
            }
            (None, None) => break,
            _ => {
                diverged = true;
                break;
            }
        }
    }

    let fallback = if diverged {
        snap_char_boundary(json, if has_prev { prev_new_end } else { 0 })
    } else {
        json.len()
    };
    let mapped_start = start_slot.mapped.unwrap_or(fallback);
    let mapped_end = end_slot.mapped.unwrap_or(fallback);
    if mapped_start <= mapped_end {
        mapped_start..mapped_end
    } else {
        mapped_end..mapped_start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_one_line_json5_without_touching_strings_or_comments() {
        let formatted = auto_indent(
            r#"{key:'a,b', nested:[1,2,], // comment
flag:true}"#,
            2,
        );

        assert_eq!(
            formatted,
            "{\n  key: 'a,b',\n  nested: [\n    1,\n    2,\n  ], // comment\n  flag: true\n}"
        );
    }

    #[test]
    fn compact_preserves_required_token_separation_and_comments() {
        assert_eq!(
            compact("{ key: true, value: 'a b' }"),
            "{key:true,value:'a b'}"
        );
        assert_eq!(
            compact("{ key: true // note\n, next: false }"),
            "{key:true// note\n,next:false}"
        );
    }

    #[test]
    fn save_format_can_preserve_or_strip_indentation() {
        let source = "{\n  key: true\n}";
        assert_eq!(format_for_save(source, false), source);
        assert_eq!(format_for_save(source, true), "{key:true}");
    }

    #[test]
    fn auto_indent_is_idempotent_on_standalone_and_block_comments() {
        let input = "{\n// one\n// two\n/*\n  hello\nworld\n*/\na:1\n}";
        let once = auto_indent(input, 2);
        assert_eq!(
            once,
            "{\n  // one\n  // two\n  /*\n  hello\n  world\n  */\n  a: 1\n}"
        );
        assert_eq!(auto_indent(&once, 2), once);

        let slash_gap = auto_indent("}/ /", 2);
        assert_eq!(slash_gap, "}/ /");
        assert_eq!(auto_indent(&slash_gap, 2), slash_gap);
    }

    #[test]
    fn source_projection_keeps_monotonic_offsets_when_editing_generated_comment_indent() {
        let mut after_block = SourceProjection::new("{\n  /*\n  a\n  */\nb:1\n}", 2);
        let after_marker = after_block.view().find("*/").unwrap() + 3;
        after_block.apply_edit(after_marker..after_marker, "x");
        after_block.apply_edit(after_marker + 1..after_marker + 2, "");
        let offsets = after_block
            .source_offsets
            .as_ref()
            .unwrap()
            .to_vec(after_block.view().len());
        assert!(offsets.windows(2).all(|w| w[0] <= w[1]));

        let mut inside_block = SourceProjection::new("{\n/*\na\n*/\n}", 2);
        let generated_indent = inside_block.view().find("a").unwrap() - 2;
        inside_block.apply_edit(generated_indent..generated_indent, "x");
        inside_block.apply_edit(generated_indent + 1..generated_indent + 2, "");
        let offsets = inside_block
            .source_offsets
            .as_ref()
            .unwrap()
            .to_vec(inside_block.view().len());
        assert!(offsets.windows(2).all(|w| w[0] <= w[1]));

        // Verify OffsetMap matches flat MappedOutput before and after edits.
        let sample = "{\n  /*\n  a\n  */\n  \"k\": [1, 2, 3], // c\n  b: 'hi'\n}";
        let (expected_view, mut expected_offsets) = auto_indent_with_map(sample, 0, 2);
        let mut proj = SourceProjection::new(sample, 2);
        assert_eq!(proj.view(), expected_view);
        let initial_map = OffsetMap::from_source(sample, 2);
        assert_eq!(initial_map.to_vec(expected_view.len()), expected_offsets);

        let mut expected_source = sample.to_owned();
        let edits: &[(std::ops::Range<usize>, &str)] = &[
            (expected_view.find('2').unwrap()..expected_view.find('2').unwrap() + 1, "200"),
            (0..0, " "),
            (3..5, ""),
            (expected_view.len()..expected_view.len(), "\n"),
        ];
        for (range, replacement) in edits {
            let start = range.start.min(proj.view().len());
            let end = range.end.min(proj.view().len());
            let source_start = expected_offsets[start];
            let source_end = expected_offsets[end];
            expected_source.replace_range(source_start..source_end, replacement);
            let source_delta = replacement.len() as isize - (source_end - source_start) as isize;
            let mut next_offsets =
                Vec::with_capacity(expected_offsets.len() - (end - start) + replacement.len());
            next_offsets.extend_from_slice(&expected_offsets[..=start]);
            for byte in 1..=replacement.len() {
                next_offsets.push(source_start + byte);
            }
            let suffix_start = end.saturating_add(1).min(expected_offsets.len());
            next_offsets.extend(expected_offsets[suffix_start..].iter().map(|offset| {
                if *offset >= source_end {
                    offset
                        .checked_add_signed(source_delta)
                        .unwrap_or(source_start)
                } else {
                    source_start + replacement.len()
                }
            }));
            expected_offsets = next_offsets;

            proj.apply_edit(start..end, replacement);
            assert_eq!(proj.source(), expected_source);
            assert_eq!(
                proj.source_offsets
                    .as_ref()
                    .unwrap()
                    .to_vec(proj.view().len()),
                expected_offsets
            );
        }
    }

    #[test]
    fn format_paste_indents_structured_fragments_and_preserves_plain_text() {
        assert_eq!(
            format_paste("".chars(), "", "".chars(), "{a:1,b:[2,3]}", 2),
            Some("{\n  a: 1,\n  b: [\n    2,\n    3\n  ]\n}".to_owned())
        );
        assert_eq!(
            format_paste("".chars(), "", "".chars(), "{a:1}\n", 2),
            Some("{\n  a: 1\n}\n".to_owned())
        );

        let before = "{\n  nested: ";
        assert_eq!(
            format_paste(before.chars(), "  nested: ", "\n".chars(), "{a:1,b:2}", 2),
            Some("{\n    a: 1,\n    b: 2\n  }".to_owned())
        );

        let unindented_line = "{\n";
        assert_eq!(
            format_paste(unindented_line.chars(), "", "\n".chars(), "a:1,b:2", 2),
            Some("  a: 1,\n  b: 2".to_owned())
        );

        let indented_line = "{\n  ";
        assert_eq!(
            format_paste(indented_line.chars(), "  ", "\n".chars(), "a:1,b:2", 2),
            Some("a: 1,\n  b: 2".to_owned())
        );

        assert_eq!(
            format_paste("  nested: {".chars(), "  nested: {", "}".chars(), "a:1", 2),
            Some("\n  a: 1\n".to_owned())
        );
        assert_eq!(
            format_paste("  nested: {".chars(), "  nested: {", "}".chars(), "a:1\n", 2),
            Some("\n  a: 1\n".to_owned())
        );
        assert_eq!(
            format_paste("  nested: { ".chars(), "  nested: { ", " }".chars(), "a:1", 2),
            Some("\n  a: 1\n".to_owned())
        );
        assert_eq!(
            format_paste("{\n  nested: { ".chars(), "  nested: { ", " }\n}".chars(), "a:1", 2),
            Some("\n    a: 1\n ".to_owned())
        );

        assert_eq!(
            format_paste("{a:'".chars(), "  a: '", "'".chars(), "{b:1}", 2),
            None
        );
        assert_eq!(
            format_paste("{// ".chars(), "  // ", "\n".chars(), "{b:1}", 2),
            None
        );
        assert_eq!(
            format_paste("{// note\r".chars(), "", "\n".chars(), "{b:1}", 2),
            Some("  {\n    b: 1\n  }".to_owned())
        );
        assert_eq!(
            format_paste("{a:".chars(), "  a: ", "\n".chars(), "hello", 2),
            None
        );
        assert_eq!(
            format_paste("".chars(), "", "".chars(), "a, b\n", 2),
            None
        );
        assert_eq!(
            format_paste("{\n".chars(), "", " \r\n".chars(), "a:1,\r\n", 2),
            Some("  a: 1,\n".to_owned())
        );
        assert_eq!(
            format_paste("{\n".chars(), "", "\r\n".chars(), "a:1,\r\n", 2),
            Some("  a: 1,".to_owned())
        );
        assert_eq!(
            format_paste("{\n  ".chars(), "  ", "\n".chars(), "a:1,", 2),
            Some("a: 1,".to_owned())
        );
    }

    #[test]
    fn incremental_lexical_scanner_handles_split_comments_and_quotes() {
        let samples = [
            "{ /* * **/ '{\\'\"//' // line\r[ { ",
            "{ // line\n /* block ** / */ \"nested [{\\\"",
            "{ a: 1 / /* mid * / */ 'done' }",
            "/{}[/",
        ];
        for sample in samples {
            let mut full = LexicalContextScanner::new();
            full.advance_str(sample);
            let expected = full.finish();
            for step in [1usize, 2, 3, 7] {
                let mut chunked = LexicalContextScanner::new();
                let mut pos = 0;
                while pos < sample.len() {
                    let end = next_chunk_end(sample, pos, step);
                    chunked.advance_str(&sample[pos..end]);
                    pos = end;
                }
                assert_eq!(
                    chunked.finish(),
                    expected,
                    "chunk size {step} diverged on {sample:?}"
                );
            }
        }
    }

    #[test]
    fn incremental_paste_formatter_matches_one_shot_across_chunk_sizes() {
        let cases = [
            ("", "", "", "{a:1,b:[2,3]}"),
            ("", "", "", "{a:1}\n"),
            ("{\n  nested: ", "  nested: ", "\n", "{a:1,b:2}"),
            ("{\n", "", "\n", "a:1,b:2"),
            ("{\n  ", "  ", "\n", "a:1,b:2"),
            ("  nested: {", "  nested: {", "}", "a:1"),
            ("  nested: { ", "  nested: { ", " }", "a:1"),
            ("{\n  nested: { ", "  nested: { ", " }\n}", "a:1"),
            ("{a:'", "  a: '", "'", "{b:1}"),
            ("{// ", "  // ", "\n", "{b:1}"),
            ("{// note\r", "", "\n", "{b:1}"),
            ("", "", "", "plain text\r\nwith lines\r"),
            (
                "{\r\n",
                "",
                "\r\n",
                "a:1,/*b*/'😀/*\\'\r\n',nested:[1,2]\r\n",
            ),
            ("", "", "", "{\n  already: 'indented',\n  items: [\n    1,\n    2\n  ]\n}"),
            ("", "", "", "   \r\n\t "),
        ];

        for (before, line_prefix, after, pasted) in cases {
            let expected = format_paste(
                before.chars(),
                line_prefix,
                after.chars(),
                pasted,
                2,
            )
            .unwrap_or_else(|| pasted.to_owned());

            for step in [1usize, 2, 3, 7, 64] {
                let mut ctx_scanner = LexicalContextScanner::new();
                let mut pos = 0;
                while pos < before.len() {
                    let end = next_chunk_end(before, pos, step);
                    ctx_scanner.advance_str(&before[pos..end]);
                    pos = end;
                }

                let mut prefix_summary = LinePrefixSummary::new();
                pos = 0;
                while pos < line_prefix.len() {
                    let end = next_chunk_end(line_prefix, pos, step);
                    prefix_summary.advance_str(&line_prefix[pos..end], 2);
                    pos = end;
                }

                let mut after_scanner = AfterContextScanner::new();
                pos = 0;
                while pos < after.len() {
                    let end = next_chunk_end(after, pos, step);
                    if after_scanner.advance_str(&after[pos..end], 2) {
                        break;
                    }
                    pos = end;
                }

                let mut formatter = PasteFormatter::new(
                    ctx_scanner.finish(),
                    prefix_summary,
                    after_scanner.finish(),
                    pasted.to_owned(),
                    2,
                );
                let result = loop {
                    match formatter.step(step) {
                        PasteFormatStep::Pending => continue,
                        PasteFormatStep::Ready(output) => break output,
                    }
                };
                assert_eq!(result, expected, "chunk size {step} failed on {pasted:?}");
            }
        }
    }

    #[test]
    fn line_prefix_summary_resets_after_bare_cr() {
        let mut prefix = LinePrefixSummary::new();
        prefix.advance_str("{ // note\r", 2);
        assert_eq!(prefix, LinePrefixSummary::new());

        prefix.advance_str("  ", 2);
        assert!(prefix.all_whitespace);
        assert_eq!(prefix.whitespace_spaces, 2);
        assert_eq!(prefix.trimmed_last, None);

        let before = "{ // note\r";
        let expected = format_paste(before.chars(), "", "\n".chars(), "a:1", 2);
        assert_eq!(expected, Some("  a: 1".to_owned()));

        let mut context = LexicalContextScanner::new();
        context.advance_str(before);
        let mut full_prefix = LinePrefixSummary::new();
        full_prefix.advance_str(before, 2);
        let mut after = AfterContextScanner::new();
        after.advance_str("\n", 2);
        let mut formatter =
            PasteFormatter::new(context.finish(), full_prefix, after.finish(), "a:1".to_owned(), 2);
        let actual = match formatter.step(usize::MAX) {
            PasteFormatStep::Ready(output) => output,
            PasteFormatStep::Pending => unreachable!(),
        };
        assert_eq!(actual, "  a: 1");
    }

    #[test]
    fn stepped_auto_indent_matches_one_shot_and_bounds_lookahead_and_output() {
        let samples = [
            "{\n  /*\n          a\n  */    \n  b: 1,\n  /* inline */   c: 2,\n  d: [   ],\n  e: {   a: 1,   // tail\n  },\n}",
            "{    \n   a: 1   ,   /* c */\n  nested: [   1 ,   2  ]\n}",
            "{\n/*\n        indented comment\n*/\n}",
        ];
        for sample in samples {
            let expected = auto_indent_with_map(sample, 0, 2);
            let mut stepped = AutoIndentCore::new(
                MappedOutput::with_source_capacity(sample.len()),
                0,
                2,
            );
            while !stepped.step(sample, 1) {}
            let actual = stepped.into_output();
            assert_eq!(actual.output, expected.0, "output mismatch for {sample:?}");
            assert_eq!(
                actual.source_offsets, expected.1,
                "source_offsets mismatch for {sample:?}"
            );
        }

        let wide_ws = format!("{{{}{}}}", " ".repeat(4096), "");
        let mut core = AutoIndentCore::new(String::new(), 0, 2);
        assert!(!core.step(&wide_ws, 64));

        let deep_brackets = "[".repeat(128);
        let mut core = AutoIndentCore::new(String::new(), 0, 2);
        assert!(!core.step(&deep_brackets, 64));

        let ctx = LexicalContextScanner::new();
        let mut after = AfterContextScanner::new();
        after.advance_str("", 2);
        let mut formatter = PasteFormatter::new(
            ctx.finish(),
            LinePrefixSummary::new(),
            after.finish(),
            deep_brackets.clone(),
            2,
        )
        .with_max_output_bytes(512);
        let aborted = loop {
            match formatter.step(64) {
                PasteFormatStep::Pending => continue,
                PasteFormatStep::Ready(output) => break output,
            }
        };
        assert_eq!(aborted, deep_brackets);
    }

    #[test]
    fn auto_indent_with_selection_preserves_cursor_and_selection() {
        let single_line =
            "{ unquotedKey: 'single-quoted', nested: { enabled: true, }, // tail\n}";
        let expected_formatted =
            "{\n  unquotedKey: 'single-quoted',\n  nested: {\n    enabled: true,\n  }, // tail\n}";

        // Cursor inside a string value and inside a key stay on the exact characters.
        for marker in ["le-quoted", "enabled", "tail"] {
            let offset = single_line.find(marker).unwrap() + 2;
            let expected_offset = expected_formatted.find(marker).unwrap() + 2;
            let (formatted, mapped) = auto_indent_with_selection(single_line, 2, offset..offset);
            assert_eq!(formatted, expected_formatted);
            assert_eq!(mapped, expected_offset..expected_offset, "marker {marker}");
        }

        // Cursor before and after ':' stays around ':' cleanly.
        let colon = single_line.find(':').unwrap();
        let expected_colon = expected_formatted.find(':').unwrap();
        assert_eq!(
            auto_indent_with_selection(single_line, 2, colon..colon).1,
            expected_colon..expected_colon
        );
        assert_eq!(
            auto_indent_with_selection(single_line, 2, colon + 1..colon + 1).1,
            expected_colon + 1..expected_colon + 1
        );
        // Cursor right before the key after ": " lands right before "'single-quoted'".
        let quoted = single_line.find("'single").unwrap();
        let expected_quoted = expected_formatted.find("'single").unwrap();
        assert_eq!(
            auto_indent_with_selection(single_line, 2, quoted..quoted).1,
            expected_quoted..expected_quoted
        );

        // Cursor inside over-indented leading whitespace before a token snaps to the token start.
        let over_indented = "{\n        \"ключ\": \"значение\"   \n  }\n";
        let expected_over = "{\n  \"ключ\": \"значение\"\n}";
        let inside_leading = over_indented.find("\"ключ\"").unwrap() - 3;
        let expected_key = expected_over.find("\"ключ\"").unwrap();
        assert_eq!(
            auto_indent_with_selection(over_indented, 2, inside_leading..inside_leading),
            (expected_over.to_owned(), expected_key..expected_key)
        );

        // Cursor in trailing horizontal spaces before a newline stays on its original line.
        let trailing_space_cursor = over_indented.find("\"значение\"").unwrap() + "\"значение\"".len() + 2;
        let expected_val_end = expected_over.find("\"значение\"").unwrap() + "\"значение\"".len();
        assert_eq!(
            auto_indent_with_selection(
                over_indented,
                2,
                trailing_space_cursor..trailing_space_cursor
            )
            .1,
            expected_val_end..expected_val_end
        );

        // Cursor right before '}' and inside trimmed trailing comment spaces.
        let before_brace = over_indented.rfind('}').unwrap();
        let expected_brace = expected_over.rfind('}').unwrap();
        assert_eq!(
            auto_indent_with_selection(over_indented, 2, before_brace..before_brace).1,
            expected_brace..expected_brace
        );
        let comment_spaces = "{ a: 1 // hi   \n}";
        let (comment_out, comment_cursor) =
            auto_indent_with_selection(comment_spaces, 2, comment_spaces.find('\n').unwrap()..comment_spaces.find('\n').unwrap());
        assert_eq!(comment_out, "{\n  a: 1 // hi\n}");
        assert_eq!(comment_cursor, "{\n  a: 1 // hi".len().."{\n  a: 1 // hi".len());

        // Selection range, reversed input safety, empty input, and EOF.
        let sel_start = over_indented.find("\"ключ\"").unwrap();
        let sel_end = over_indented.find("\"значение\"").unwrap() + "\"значение\"".len();
        let expected_sel_end = expected_over.find("\"значение\"").unwrap() + "\"значение\"".len();
        assert_eq!(
            auto_indent_with_selection(over_indented, 2, sel_end..sel_start).1,
            expected_key..expected_sel_end
        );
        assert_eq!(auto_indent_with_selection("", 2, 0..0), (String::new(), 0..0));
        assert_eq!(
            auto_indent_with_selection("   \n  ", 2, 3..3),
            (String::new(), 0..0)
        );
        assert_eq!(
            auto_indent_with_selection(single_line, 2, single_line.len()..single_line.len()).1,
            expected_formatted.len()..expected_formatted.len()
        );
    }

    #[test]
    fn map_json5_to_json_selection_preserves_cursor_across_conversions() {
        let example_json5 = "{ unquotedKey: 'single-quoted strings are valid', numbers: [0xdecaf, +Infinity, NaN, .5,], nested: { enabled: true, trailingComma: 'yes', }, }";
        let example_json = "{\n  \"unquotedKey\": \"single-quoted strings are valid\",\n  \"numbers\": [\n    912559,\n    null,\n    null,\n    0.5\n  ],\n  \"nested\": {\n    \"enabled\": true,\n    \"trailingComma\": \"yes\"\n  }\n}";

        // Unquoted key -> quoted key, single-quoted string -> double-quoted, 0xdecaf -> 912559, .5 -> 0.5.
        for (needle5, needle_json, delta) in [
            ("unquotedKey", "unquotedKey\"", 4usize),
            ("strings", "strings", 3usize),
            ("enabled", "enabled\"", 2usize),
            ("yes", "yes\"", 1usize),
        ] {
            let off5 = example_json5.find(needle5).unwrap() + delta;
            let off_json = example_json.find(needle_json).unwrap() + delta;
            assert_eq!(
                map_json5_to_json_selection(example_json5, example_json, off5..off5),
                off_json..off_json,
                "cursor in {needle5}"
            );
        }

        // Number transforms: +Infinity -> null, .5 -> 0.5 (shifted by leading '0').
        let inf = example_json5.find("+Infinity").unwrap();
        let inf_json = example_json.find("null,").unwrap();
        assert_eq!(
            map_json5_to_json_selection(example_json5, example_json, inf..inf),
            inf_json..inf_json
        );
        let dot5 = example_json5.find(".5").unwrap();
        let zero_dot5 = example_json.find("0.5").unwrap();
        assert_eq!(
            map_json5_to_json_selection(example_json5, example_json, dot5 + 1..dot5 + 1),
            zero_dot5 + 2..zero_dot5 + 2
        );

        // Trailing comma before ']' maps to the end of '.5' before the comma and right before ']' after it.
        let trailing_arr_comma = example_json5.find(",]").unwrap();
        let json_close_bracket = example_json.find("\n  ],").unwrap() + 3;
        assert_eq!(
            map_json5_to_json_selection(
                example_json5,
                example_json,
                trailing_arr_comma..trailing_arr_comma,
            ),
            (zero_dot5 + 3)..(zero_dot5 + 3)
        );
        assert_eq!(
            map_json5_to_json_selection(
                example_json5,
                example_json,
                (trailing_arr_comma + 1)..(trailing_arr_comma + 1),
            ),
            json_close_bracket..json_close_bracket
        );

        // Escapes in strings ('it\'s "ok"', line continuations, \x41).
        let escaped5 = r#"{ msg: 'it\'s "ok"', cont: "a\
b", hex: "\x41b" }"#;
        let escaped_json = "{\n  \"msg\": \"it's \\\"ok\\\"\",\n  \"cont\": \"ab\",\n  \"hex\": \"\\u0041b\"\n}";
        let after_apo = escaped5.find("s \"").unwrap();
        let after_apo_json = escaped_json.find("s \\\"").unwrap();
        assert_eq!(
            map_json5_to_json_selection(escaped5, escaped_json, after_apo..after_apo),
            after_apo_json..after_apo_json
        );
        let at_b = escaped5.rfind("b\", hex").unwrap();
        let at_b_json = escaped_json.find("ab\"").unwrap() + 1;
        assert_eq!(
            map_json5_to_json_selection(escaped5, escaped_json, at_b..at_b),
            at_b_json..at_b_json
        );
        let at_hex_b = escaped5.rfind('b').unwrap();
        let at_hex_b_json = escaped_json.rfind('b').unwrap();
        assert_eq!(
            map_json5_to_json_selection(escaped5, escaped_json, at_hex_b..at_hex_b),
            at_hex_b_json..at_hex_b_json
        );

        // Comments: standalone comment before property moves to that property; inline trailing comment stays on previous token's line.
        let with_comments = "{\n  // header\n  a: 1, // inline\n  b: 2\n}";
        let converted = "{\n  \"a\": 1,\n  \"b\": 2\n}";
        let in_header = with_comments.find("header").unwrap();
        let at_a = converted.find("\"a\"").unwrap();
        assert_eq!(
            map_json5_to_json_selection(with_comments, converted, in_header..in_header),
            at_a..at_a
        );
        let in_inline = with_comments.find("inline").unwrap();
        let after_comma = converted.find("1,").unwrap() + 2;
        assert_eq!(
            map_json5_to_json_selection(with_comments, converted, in_inline..in_inline),
            after_comma..after_comma
        );

        // Multi-token selection, leading whitespace, empty/blank, and EOF.
        let sel_a = example_json5.find("unquotedKey").unwrap();
        let sel_end = example_json5.find("valid'").unwrap() + "valid'".len();
        let json_a = example_json.find("\"unquotedKey\"").unwrap();
        let json_end = example_json.find("valid\"").unwrap() + "valid\"".len();
        assert_eq!(
            map_json5_to_json_selection(example_json5, example_json, sel_a..sel_end),
            json_a..json_end
        );
        assert_eq!(map_json5_to_json_selection("", "", 0..0), 0..0);
        assert_eq!(map_json5_to_json_selection("  \n", "", 2..2), 0..0);
        assert_eq!(
            map_json5_to_json_selection(
                example_json5,
                example_json,
                example_json5.len()..example_json5.len()
            ),
            example_json.len()..example_json.len()
        );
    }
}
