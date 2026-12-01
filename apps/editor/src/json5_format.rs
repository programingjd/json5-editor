#[allow(dead_code)]
pub(super) struct SourceProjection {
    source: String,
    view: String,
    /// Maps every byte boundary in `view` to a byte boundary in `source`.
    source_offsets: Vec<usize>,
}

#[allow(dead_code)]
impl SourceProjection {
    pub(super) fn new(source: &str, width: usize) -> Self {
        let (view, source_offsets) = auto_indent_with_map(source, 0, width);
        Self {
            source: source.to_owned(),
            view,
            source_offsets,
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
        let source_start = self.source_offsets[view_range.start];
        let source_end = self.source_offsets[view_range.end];
        self.source
            .replace_range(source_start..source_end, replacement);

        let source_delta = replacement.len() as isize - (source_end - source_start) as isize;
        let mut source_offsets =
            Vec::with_capacity(self.source_offsets.len() - view_range.len() + replacement.len());
        source_offsets.extend_from_slice(&self.source_offsets[..=view_range.start]);
        for byte in 1..=replacement.len() {
            source_offsets.push(source_start + byte);
        }
        let suffix_start = view_range
            .end
            .saturating_add(1)
            .min(self.source_offsets.len());
        source_offsets.extend(self.source_offsets[suffix_start..].iter().map(|offset| {
            if *offset >= source_end {
                offset
                    .checked_add_signed(source_delta)
                    .unwrap_or(source_start)
            } else {
                source_start + replacement.len()
            }
        }));

        self.view.replace_range(view_range, replacement);
        self.source_offsets = source_offsets;
    }
}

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
        for _ in 0..depth.saturating_mul(width) {
            self.push(' ');
        }
    }

    fn trim_trailing_space(&mut self) {
        let trimmed = self.trim_end_matches([' ', '\t']).len();
        self.truncate(trimmed);
    }
}

struct MappedOutput {
    output: String,
    source_offsets: Vec<usize>,
}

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
        let mut scanned = 0usize;
        let scan_start = *self.scan_pos_mut();
        while *self.scan_pos_mut() < source.len() && scanned < budget {
            let pos = *self.scan_pos_mut();
            let character = source[pos..].chars().next().expect("valid utf8");
            if !character.is_whitespace() {
                return (scanned, Some(Some(character)));
            }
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
            let len = character.len_utf8();
            *self.scan_pos_mut() += len;
            scanned += len;
        }
        if *self.scan_pos_mut() >= source.len() {
            (scanned, Some(None))
        } else {
            let _ = scan_start;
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
        while work < max_bytes && (self.pending_lookahead.is_some() || self.pos < source.len()) {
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
            let character = source[source_start..].chars().next().expect("valid utf8");
            let source_end = source_start + character.len_utf8();
            let rest = &source[source_end..];
            let next = rest.chars().next();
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
                if character == '*' && next == Some('/') {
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
                        for _ in existing..target {
                            self.output.push_virtual(' ', source_end);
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
            } else if character == '/' && next == Some('/') {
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
            } else if character == '/' && next == Some('*') {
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
            } else if character.is_whitespace() {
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
                if !self.output.output().ends_with('\n')
                    && !self.output.output().is_empty()
                    && !matches!(self.output.output().chars().last(), Some('{' | '['))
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
                self.output.append_source(source, source_start..source_end);
            }

            self.pos = next_pos;
            work += (next_pos - source_start) + self.output.output().len().saturating_sub(out_before);
        }

        if self.pos >= source.len() && self.pending_lookahead.is_none() {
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
        assert!(after_block.source_offsets.windows(2).all(|w| w[0] <= w[1]));

        let mut inside_block = SourceProjection::new("{\n/*\na\n*/\n}", 2);
        let generated_indent = inside_block.view().find("a").unwrap() - 2;
        inside_block.apply_edit(generated_indent..generated_indent, "x");
        inside_block.apply_edit(generated_indent + 1..generated_indent + 2, "");
        assert!(inside_block.source_offsets.windows(2).all(|w| w[0] <= w[1]));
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
}
