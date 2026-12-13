use std::{collections::BTreeSet, ops::Range};
use tree_sitter::{InputEdit, Query, QueryCursor, StreamingIterator, Tree};

use crate::{
    SyntaxResult,
    syntax_data::{DiagnosticData, SEMANTIC_NAMES},
};

pub(super) struct DocumentParser {
    parser: tree_sitter::Parser,
    query: Query,
    tree: Option<Tree>,
}

impl DocumentParser {
    pub(super) fn new() -> Result<Self, String> {
        let grammar = tree_sitter_json5_orchard::LANGUAGE.into();
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&grammar)
            .map_err(|error| error.to_string())?;
        let query = Query::new(&grammar, tree_sitter_json5_orchard::HIGHLIGHTS_QUERY)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            parser,
            query,
            tree: None,
        })
    }

    pub(super) fn reset(&mut self) {
        self.tree = None;
    }

    pub(super) fn convert_to_json(
        &mut self,
        source: &str,
        view: &str,
        compact: bool,
    ) -> Result<String, String> {
        if let Some(result) = crate::json_conversion::try_convert_fast(source, compact) {
            return result;
        }
        if is_blank(source) {
            return Ok(String::new());
        }
        if source == view
            && let Some(tree) = &self.tree
        {
            return crate::json_conversion::convert(tree, source, compact);
        }
        // The editor tree uses display offsets. Validate the original source
        // when generated formatting differs, without replacing the editor tree.
        let tree = self
            .parser
            .parse(source, None)
            .ok_or("JSON5 parsing was cancelled")?;
        crate::json_conversion::convert(&tree, source, compact)
    }

    pub(super) fn edit(&mut self, edit: &InputEdit) {
        if let Some(tree) = &mut self.tree {
            tree.edit(edit);
        }
    }

    pub(super) fn analyze(&mut self, source: &str) -> SyntaxResult {
        if is_blank(source) {
            self.tree = self.parser.parse(source, self.tree.as_ref());
            return SyntaxResult {
                highlights: Vec::new(),
                folds: Vec::new(),
                brackets: Vec::new(),
                diagnostics: "[]".into(),
            };
        }
        if let Some(fast) = try_fast_analyze(source) {
            // Valid JSON5 fast path avoids allocating a multi-hundred-MB CST on
            // large files; convert_to_json and invalid edits parse on demand.
            self.tree = None;
            return fast;
        }
        self.analyze_with_tree_sitter(source)
    }

    pub(super) fn analyze_with_tree_sitter(&mut self, source: &str) -> SyntaxResult {
        self.tree = self.parser.parse(source, self.tree.as_ref());
        if is_blank(source) {
            return SyntaxResult {
                highlights: Vec::new(),
                folds: Vec::new(),
                brackets: Vec::new(),
                diagnostics: "[]".into(),
            };
        }
        let (folds, pairs, strings) = json5_structure(source);
        let mut captures = Vec::new();
        let mut escapes = Vec::new();
        let mut diagnostics = Vec::new();
        for range in strings {
            escapes.extend(scan_string_escapes(source, range.clone()));
            captures.push((range, 2));
        }
        escapes.sort_by_key(|(range, valid)| (range.start, range.end, *valid));
        escapes.dedup();
        // A rejected escape can make Tree-sitter recover the entire document
        // as one ERROR node. Repair only those known lexical errors in a
        // temporary parse, preserving byte offsets and newlines, so unrelated
        // syntax errors still get their own diagnostics. Keep the original
        // tree for incremental edits and never change the saved source.
        let recovered_source = self
            .tree
            .as_ref()
            .filter(|tree| tree.root_node().has_error())
            .and_then(|_| recover_invalid_escapes(source, &escapes));
        let recovered_tree = recovered_source
            .as_ref()
            .and_then(|source| self.parser.parse(source, None));
        let parse_source = recovered_source
            .as_deref()
            .filter(|_| recovered_tree.is_some())
            .unwrap_or(source.as_bytes());
        for (range, valid) in &escapes {
            if *valid {
                captures.push((range.clone(), 9));
            } else {
                diagnostics.push(DiagnosticData {
                    start: range.start,
                    end: range.end,
                    message: "Invalid JSON5 string escape".into(),
                    code: "json5/invalid-escape".into(),
                });
            }
        }
        if let Some(tree) = recovered_tree.as_ref().or(self.tree.as_ref()) {
            let names = self.query.capture_names();
            let mut cursor = QueryCursor::new();
            let mut matches = cursor.matches(&self.query, tree.root_node(), parse_source);
            while let Some(query_match) = matches.next() {
                for capture in query_match.captures() {
                    let name = names[capture.index as usize];
                    let range = capture.node.byte_range();
                    if range.is_empty() {
                        continue;
                    }
                    captures.push((range, semantic_id(name)));
                }
            }
            let mut pending = vec![tree.root_node()];
            while let Some(node) = pending.pop() {
                if !node.has_error() {
                    continue;
                }
                if node.is_error() || node.is_missing() {
                    let mut start = node.start_byte().min(source.len());
                    let mut end = node.end_byte().min(source.len());
                    if start == end {
                        if let Some(ch) = source[end..].chars().next() {
                            end += ch.len_utf8();
                        } else if let Some(ch) = source[..start].chars().next_back() {
                            start -= ch.len_utf8();
                        }
                    }
                    diagnostics.push(DiagnosticData {
                        start,
                        end,
                        message: if node.is_missing() {
                            format!("Expected `{}`", node.kind())
                        } else {
                            "Invalid JSON5 syntax".into()
                        },
                        code: "json5/syntax".into(),
                    });
                    continue;
                }
                for index in (0..node.child_count()).rev() {
                    if let Some(child) = node.child(index)
                        && child.has_error()
                    {
                        pending.push(child);
                    }
                }
            }
        }
        let mut endpoints = Vec::with_capacity(pairs.len() * 2);
        for (open, close) in pairs {
            endpoints.push((open, close));
            endpoints.push((close, open));
        }
        endpoints.sort_unstable();
        SyntaxResult {
            highlights: flatten_highlights(captures),
            folds: folds.into_iter().flatten().collect(),
            brackets: endpoints
                .into_iter()
                .flat_map(|(at, matching)| [at as u32, matching as u32])
                .collect(),
            diagnostics: serde_json::to_string(&diagnostics).expect("serializable diagnostics"),
        }
    }
}

/// Returns whether `source` contains only JSON5 whitespace (including optional BOM).
pub(super) fn is_blank(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
                return false;
            }
            i += 1;
        } else {
            return source[i..]
                .chars()
                .all(|ch| (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{FEFF}');
        }
    }
    true
}

fn semantic_id(capture: &str) -> u32 {
    let name = match capture {
        "constant.numeric" => "number",
        "constant.builtin.boolean" => "boolean",
        "constant.builtin" => "constant",
        name => name,
    };
    SEMANTIC_NAMES
        .iter()
        .position(|entry| *entry == name)
        .unwrap_or(10) as u32
}

// Resolve overlap once in the worker, rather than searching all captures for
// every visible segment on every rendered frame.
fn flatten_highlights(captures: Vec<(Range<usize>, u32)>) -> Vec<u32> {
    let mut events = Vec::with_capacity(captures.len() * 2);
    for (index, (range, _)) in captures.iter().enumerate() {
        events.push((range.start, true, index));
        events.push((range.end, false, index));
    }
    events.sort_unstable();
    let mut active = BTreeSet::new();
    let mut runs: Vec<u32> = Vec::new();
    let mut previous = 0;
    for (position, start, index) in events {
        if position > previous
            && let Some(&(_, _, semantic, _)) = active.first()
        {
            if runs.len() >= 3
                && runs[runs.len() - 2] == previous as u32
                && runs[runs.len() - 1] == semantic
            {
                let end_index = runs.len() - 2;
                runs[end_index] = position as u32;
            } else {
                runs.extend([previous as u32, position as u32, semantic]);
            }
        }
        let (range, semantic) = &captures[index];
        // Escape spans override their enclosing key or string. A key's base
        // color still takes precedence over the generic string capture.
        let priority = match *semantic {
            9 => 0,
            1 => 1,
            2 => 2,
            _ => 3,
        };
        let key = (priority, range.len(), *semantic, index);
        if start {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        previous = position;
    }
    runs
}

fn scan_string_escapes(source: &str, range: Range<usize>) -> Vec<(Range<usize>, bool)> {
    let node_start = range.start;
    let node_end = range.end.min(source.len());
    if node_start >= node_end {
        return Vec::new();
    }

    let bytes = source.as_bytes();
    let mut start = node_start + usize::from(matches!(bytes[node_start], b'\'' | b'"'));
    let mut end = node_end;
    if end > start && matches!(bytes[end - 1], b'\'' | b'"') && bytes[end - 1] == bytes[node_start]
    {
        end -= 1;
    }

    let mut escapes = Vec::new();
    while start < end {
        if bytes[start] != b'\\' {
            start += 1;
            continue;
        }

        let escape_start = start;
        let Some(&next) = bytes.get(start + 1).filter(|_| start + 1 < end) else {
            escapes.push((escape_start..end, false));
            break;
        };
        start += 2;
        let valid = match next {
            b'\'' | b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' => true,
            b'0' => !bytes.get(start).is_some_and(u8::is_ascii_digit),
            b'x' | b'u' => {
                let digits = if next == b'x' { 2 } else { 4 };
                let digits_start = start;
                while start < end
                    && start - digits_start < digits
                    && bytes[start].is_ascii_hexdigit()
                {
                    start += 1;
                }
                // Leave a following backslash for the next iteration rather
                // than swallowing a second invalid escape as a hex digit.
                start - digits_start == digits
            }
            b'\n' => true,
            b'\r' => {
                if bytes.get(start) == Some(&b'\n') && start < end {
                    start += 1;
                }
                true
            }
            _ => {
                // Diagnostic endpoints must remain UTF-8 character boundaries.
                let next = source[escape_start + 1..end].chars().next().unwrap();
                start = escape_start + 1 + next.len_utf8();
                false
            }
        };
        escapes.push((escape_start..start, valid));
    }
    escapes
}

fn recover_invalid_escapes(source: &str, escapes: &[(Range<usize>, bool)]) -> Option<Vec<u8>> {
    let mut recovered = None;
    for (range, valid) in escapes {
        if *valid {
            continue;
        }
        let bytes = recovered.get_or_insert_with(|| source.as_bytes().to_vec());
        if range.start + 1 < range.end {
            let next = source[range.start + 1..range.end].chars().next().unwrap();
            // Replace the escape code with `n` (a valid escape) and pad a
            // non-ASCII code's remaining bytes without changing source offsets.
            bytes[range.start + 1] = b'n';
            bytes[range.start + 2..range.start + 1 + next.len_utf8()].fill(b' ');
        } else {
            bytes[range.start] = b' ';
        }
    }
    recovered
}

fn json5_structure(source: &str) -> (Vec<[u32; 4]>, Vec<(usize, usize)>, Vec<Range<usize>>) {
    let bytes = source.as_bytes();
    let mut index = 0;
    let mut line = 0;
    let mut line_start = 0;
    let mut quote = None;
    let mut quote_start = 0;
    let mut strings = Vec::new();
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut stack = Vec::<(u8, usize, usize, usize)>::new();
    let mut folds = Vec::new();
    let mut pairs = Vec::new();

    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\n' {
            line += 1;
            line_start = index + 1;
        }
        if line_comment {
            if byte == b'\n' {
                line_comment = false;
            }
            index += 1;
            continue;
        }
        if block_comment {
            if byte == b'*' && bytes.get(index + 1) == Some(&b'/') {
                block_comment = false;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == delimiter {
                quote = None;
                strings.push(quote_start..index + 1);
            }
            index += 1;
            continue;
        }

        match byte {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                line_comment = true;
                index += 2;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                block_comment = true;
                index += 2;
            }
            b'\'' | b'"' => {
                quote = Some(byte);
                quote_start = index;
                index += 1;
            }
            b'{' | b'[' => {
                stack.push((byte, line, index, index - line_start));
                index += 1;
            }
            b'}' | b']' => {
                let expected = if byte == b'}' { b'{' } else { b'[' };
                if stack
                    .last()
                    .is_some_and(|(open, _, _, _)| *open == expected)
                    && let Some((_, start_line, start, start_column)) = stack.pop()
                {
                    pairs.push((start, index));
                    if line > start_line {
                        folds.push([
                            start_line as u32,
                            line as u32,
                            start_column as u32,
                            (index - line_start + 1) as u32,
                        ]);
                    }
                }
                index += 1;
            }
            _ => index += 1,
        }
    }

    folds.sort_unstable();
    pairs.sort_unstable();
    if quote.is_some() {
        strings.push(quote_start..source.len());
    }
    (folds, pairs, strings)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
    Object,
    Array,
}

#[derive(Clone, Copy)]
struct OpenContainer {
    kind: ContainerKind,
    open_pos: usize,
    bracket_idx: usize,
    fold_idx: usize,
    start_line: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    Value,
    ObjectKeyOrClose,
    ObjectColon,
    ObjectCommaOrClose,
    ArrayValueOrClose,
    ArrayCommaOrClose,
    Done,
}

#[inline]
fn push_highlight(highlights: &mut Vec<u32>, start: usize, end: usize, semantic: u32) {
    if start >= end {
        return;
    }
    let start = start as u32;
    let end = end as u32;
    let len = highlights.len();
    if len >= 3 && highlights[len - 2] == start && highlights[len - 1] == semantic {
        highlights[len - 2] = end;
    } else {
        highlights.extend_from_slice(&[start, end, semantic]);
    }
}

#[inline]
fn is_ascii_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

#[inline]
fn is_ascii_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Single-pass iterative JSON5 validator and syntax extractor.
///
/// Returns `Some(SyntaxResult)` only when the entire input is provably valid JSON5
/// with identical highlights, folds, and bracket endpoints to the Tree-sitter path.
/// Any syntax error, invalid escape, or non-ASCII syntax edge case returns `None`
/// so the caller falls back to Tree-sitter's full parser and error recovery.
fn try_fast_analyze(source: &str) -> Option<SyntaxResult> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    if len > u32::MAX as usize {
        return None;
    }

    let mut pos = 0usize;
    let mut line = 0usize;
    let mut line_start = 0usize;
    let mut highlights = Vec::with_capacity((len / 6).min(16 * 1024 * 1024));
    let mut folds = Vec::with_capacity((len / 48).min(4 * 1024 * 1024));
    let mut brackets = Vec::with_capacity((len / 48).min(4 * 1024 * 1024));
    let mut stack = Vec::<OpenContainer>::with_capacity(64);
    let mut has_single_line_fold = false;
    let mut needs_fold_sort = false;
    let mut last_fold_start_line: Option<usize> = None;

    let skip_trivia = |pos: &mut usize,
                       line: &mut usize,
                       line_start: &mut usize,
                       highlights: &mut Vec<u32>|
     -> Option<()> {
        while *pos < len {
            let b = bytes[*pos];
            match b {
                b' ' | b'\t' | b'\r' | 0x0b | 0x0c => {
                    *pos += 1;
                }
                b'\n' => {
                    *line += 1;
                    *pos += 1;
                    *line_start = *pos;
                }
                0xEF if bytes.get(*pos + 1) == Some(&0xBB) && bytes.get(*pos + 2) == Some(&0xBF) => {
                    *pos += 3;
                }
                b'/' => match bytes.get(*pos + 1) {
                    Some(b'/') => {
                        let start = *pos;
                        *pos += 2;
                        while *pos < len {
                            let cb = bytes[*pos];
                            if cb == b'\n' {
                                break;
                            }
                            if cb == b'\r' {
                                return None;
                            }
                            if cb == 0xE2
                                && bytes.get(*pos + 1) == Some(&0x80)
                                && matches!(bytes.get(*pos + 2), Some(0xA8 | 0xA9))
                            {
                                return None;
                            }
                            *pos += 1;
                        }
                        push_highlight(highlights, start, *pos, 8);
                    }
                    Some(b'*') => {
                        let start = *pos;
                        *pos += 2;
                        let mut closed = false;
                        while *pos < len {
                            let cb = bytes[*pos];
                            if cb == b'*' && bytes.get(*pos + 1) == Some(&b'/') {
                                *pos += 2;
                                closed = true;
                                break;
                            }
                            if cb == b'\n' {
                                *line += 1;
                                *line_start = *pos + 1;
                            }
                            *pos += 1;
                        }
                        if !closed {
                            return None;
                        }
                        push_highlight(highlights, start, *pos, 8);
                    }
                    _ => break,
                },
                b if b >= 0x80 => return None,
                _ => break,
            }
        }
        Some(())
    };

    let parse_string = |pos: &mut usize,
                        line: &mut usize,
                        line_start: &mut usize,
                        highlights: &mut Vec<u32>,
                        base_semantic: u32|
     -> Option<()> {
        let delim = bytes[*pos];
        let mut seg_start = *pos;
        *pos += 1;
        while *pos < len {
            let b = bytes[*pos];
            if b == delim {
                *pos += 1;
                push_highlight(highlights, seg_start, *pos, base_semantic);
                return Some(());
            }
            if b == b'\\' {
                let esc_start = *pos;
                push_highlight(highlights, seg_start, esc_start, base_semantic);
                let next = *bytes.get(*pos + 1)?;
                *pos += 2;
                match next {
                    b'\'' | b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' => {}
                    b'0' => {
                        if bytes.get(*pos).is_some_and(u8::is_ascii_digit) {
                            return None;
                        }
                    }
                    b'x' => {
                        if *pos + 2 > len
                            || !bytes[*pos].is_ascii_hexdigit()
                            || !bytes[*pos + 1].is_ascii_hexdigit()
                        {
                            return None;
                        }
                        *pos += 2;
                    }
                    b'u' => {
                        if *pos + 4 > len
                            || !bytes[*pos].is_ascii_hexdigit()
                            || !bytes[*pos + 1].is_ascii_hexdigit()
                            || !bytes[*pos + 2].is_ascii_hexdigit()
                            || !bytes[*pos + 3].is_ascii_hexdigit()
                        {
                            return None;
                        }
                        *pos += 4;
                    }
                    b'\n' => {
                        *line += 1;
                        *line_start = *pos;
                    }
                    b'\r' => {
                        if bytes.get(*pos) == Some(&b'\n') {
                            *pos += 1;
                            *line += 1;
                            *line_start = *pos;
                        }
                    }
                    _ => return None,
                }
                push_highlight(highlights, esc_start, *pos, 9);
                seg_start = *pos;
                continue;
            }
            if b < 0x20 {
                return None;
            }
            *pos += 1;
        }
        None
    };

    let mut expect = Expect::Value;
    loop {
        skip_trivia(&mut pos, &mut line, &mut line_start, &mut highlights)?;
        if expect == Expect::Done {
            if pos != len {
                return None;
            }
            break;
        }
        if pos >= len {
            return None;
        }

        let b = bytes[pos];
        match expect {
            Expect::ObjectKeyOrClose => {
                if b == b'}' {
                    let open = stack.pop()?;
                    if open.kind != ContainerKind::Object {
                        return None;
                    }
                    let close_pos = pos;
                    brackets[open.bracket_idx * 2 + 1] = close_pos as u32;
                    brackets.push(close_pos as u32);
                    brackets.push(open.open_pos as u32);
                    if line > open.start_line {
                        folds[open.fold_idx * 4 + 1] = line as u32;
                        folds[open.fold_idx * 4 + 3] = (close_pos - line_start + 1) as u32;
                    } else {
                        has_single_line_fold = true;
                    }
                    pos += 1;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                } else if b == b'"' || b == b'\'' {
                    parse_string(&mut pos, &mut line, &mut line_start, &mut highlights, 1)?;
                    expect = Expect::ObjectColon;
                } else if is_ascii_ident_start(b) {
                    let start = pos;
                    pos += 1;
                    while pos < len && is_ascii_ident_continue(bytes[pos]) {
                        pos += 1;
                    }
                    if pos < len && (bytes[pos] == b'\\' || bytes[pos] >= 0x80) {
                        return None;
                    }
                    push_highlight(&mut highlights, start, pos, 1);
                    expect = Expect::ObjectColon;
                } else {
                    return None;
                }
            }
            Expect::ObjectColon => {
                if b != b':' {
                    return None;
                }
                pos += 1;
                expect = Expect::Value;
            }
            Expect::ObjectCommaOrClose => {
                if b == b',' {
                    push_highlight(&mut highlights, pos, pos + 1, 7);
                    pos += 1;
                    expect = Expect::ObjectKeyOrClose;
                } else if b == b'}' {
                    let open = stack.pop()?;
                    if open.kind != ContainerKind::Object {
                        return None;
                    }
                    let close_pos = pos;
                    brackets[open.bracket_idx * 2 + 1] = close_pos as u32;
                    brackets.push(close_pos as u32);
                    brackets.push(open.open_pos as u32);
                    if line > open.start_line {
                        folds[open.fold_idx * 4 + 1] = line as u32;
                        folds[open.fold_idx * 4 + 3] = (close_pos - line_start + 1) as u32;
                    } else {
                        has_single_line_fold = true;
                    }
                    pos += 1;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                } else {
                    return None;
                }
            }
            Expect::ArrayValueOrClose => {
                if b == b']' {
                    let open = stack.pop()?;
                    if open.kind != ContainerKind::Array {
                        return None;
                    }
                    let close_pos = pos;
                    brackets[open.bracket_idx * 2 + 1] = close_pos as u32;
                    brackets.push(close_pos as u32);
                    brackets.push(open.open_pos as u32);
                    if line > open.start_line {
                        folds[open.fold_idx * 4 + 1] = line as u32;
                        folds[open.fold_idx * 4 + 3] = (close_pos - line_start + 1) as u32;
                    } else {
                        has_single_line_fold = true;
                    }
                    pos += 1;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                } else {
                    expect = Expect::Value;
                }
            }
            Expect::ArrayCommaOrClose => {
                if b == b',' {
                    push_highlight(&mut highlights, pos, pos + 1, 7);
                    pos += 1;
                    expect = Expect::ArrayValueOrClose;
                } else if b == b']' {
                    let open = stack.pop()?;
                    if open.kind != ContainerKind::Array {
                        return None;
                    }
                    let close_pos = pos;
                    brackets[open.bracket_idx * 2 + 1] = close_pos as u32;
                    brackets.push(close_pos as u32);
                    brackets.push(open.open_pos as u32);
                    if line > open.start_line {
                        folds[open.fold_idx * 4 + 1] = line as u32;
                        folds[open.fold_idx * 4 + 3] = (close_pos - line_start + 1) as u32;
                    } else {
                        has_single_line_fold = true;
                    }
                    pos += 1;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                } else {
                    return None;
                }
            }
            Expect::Value => match b {
                b'{' | b'[' => {
                    let bracket_idx = brackets.len() / 2;
                    brackets.push(pos as u32);
                    brackets.push(0);
                    let fold_idx = folds.len() / 4;
                    if last_fold_start_line == Some(line) {
                        needs_fold_sort = true;
                    }
                    last_fold_start_line = Some(line);
                    folds.extend_from_slice(&[line as u32, 0, (pos - line_start) as u32, 0]);
                    let kind = if b == b'{' {
                        ContainerKind::Object
                    } else {
                        ContainerKind::Array
                    };
                    stack.push(OpenContainer {
                        kind,
                        open_pos: pos,
                        bracket_idx,
                        fold_idx,
                        start_line: line,
                    });
                    pos += 1;
                    expect = if kind == ContainerKind::Object {
                        Expect::ObjectKeyOrClose
                    } else {
                        Expect::ArrayValueOrClose
                    };
                }
                b'"' | b'\'' => {
                    parse_string(&mut pos, &mut line, &mut line_start, &mut highlights, 2)?;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                }
                b't' => {
                    if !bytes[pos..].starts_with(b"true") {
                        return None;
                    }
                    let end = pos + 4;
                    if bytes
                        .get(end)
                        .is_some_and(|&next| is_ascii_ident_continue(next) || next >= 0x80)
                    {
                        return None;
                    }
                    push_highlight(&mut highlights, pos, end, 4);
                    pos = end;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                }
                b'f' => {
                    if !bytes[pos..].starts_with(b"false") {
                        return None;
                    }
                    let end = pos + 5;
                    if bytes
                        .get(end)
                        .is_some_and(|&next| is_ascii_ident_continue(next) || next >= 0x80)
                    {
                        return None;
                    }
                    push_highlight(&mut highlights, pos, end, 4);
                    pos = end;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                }
                b'n' => {
                    if !bytes[pos..].starts_with(b"null") {
                        return None;
                    }
                    let end = pos + 4;
                    if bytes
                        .get(end)
                        .is_some_and(|&next| is_ascii_ident_continue(next) || next >= 0x80)
                    {
                        return None;
                    }
                    push_highlight(&mut highlights, pos, end, 5);
                    pos = end;
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                }
                b'+' | b'-' | b'0'..=b'9' | b'.' | b'I' | b'N' => {
                    let start = pos;
                    if b == b'+' || b == b'-' {
                        pos += 1;
                        if pos >= len {
                            return None;
                        }
                    }
                    let nb = bytes[pos];
                    if nb == b'I' {
                        if !bytes[pos..].starts_with(b"Infinity") {
                            return None;
                        }
                        pos += 8;
                    } else if nb == b'N' {
                        if !bytes[pos..].starts_with(b"NaN") {
                            return None;
                        }
                        pos += 3;
                    } else if nb == b'0' && matches!(bytes.get(pos + 1), Some(b'x' | b'X')) {
                        pos += 2;
                        let hex_start = pos;
                        while pos < len && bytes[pos].is_ascii_hexdigit() {
                            pos += 1;
                        }
                        if pos == hex_start {
                            return None;
                        }
                    } else if nb == b'.' {
                        pos += 1;
                        let frac_start = pos;
                        while pos < len && bytes[pos].is_ascii_digit() {
                            pos += 1;
                        }
                        if pos == frac_start {
                            return None;
                        }
                        if pos < len && matches!(bytes[pos], b'e' | b'E') {
                            pos += 1;
                            if pos < len && matches!(bytes[pos], b'+' | b'-') {
                                pos += 1;
                            }
                            let exp_start = pos;
                            while pos < len && bytes[pos].is_ascii_digit() {
                                pos += 1;
                            }
                            if pos == exp_start {
                                return None;
                            }
                        }
                    } else if nb.is_ascii_digit() {
                        if nb == b'0' {
                            pos += 1;
                            if pos < len && bytes[pos].is_ascii_digit() {
                                return None;
                            }
                        } else {
                            pos += 1;
                            while pos < len && bytes[pos].is_ascii_digit() {
                                pos += 1;
                            }
                        }
                        if pos < len && bytes[pos] == b'.' {
                            pos += 1;
                            while pos < len && bytes[pos].is_ascii_digit() {
                                pos += 1;
                            }
                        }
                        if pos < len && matches!(bytes[pos], b'e' | b'E') {
                            pos += 1;
                            if pos < len && matches!(bytes[pos], b'+' | b'-') {
                                pos += 1;
                            }
                            let exp_start = pos;
                            while pos < len && bytes[pos].is_ascii_digit() {
                                pos += 1;
                            }
                            if pos == exp_start {
                                return None;
                            }
                        }
                    } else {
                        return None;
                    }
                    if bytes.get(pos).is_some_and(|&next| {
                        is_ascii_ident_continue(next) || next == b'.' || next >= 0x80
                    }) {
                        return None;
                    }
                    push_highlight(&mut highlights, start, pos, 3);
                    expect = match stack.last() {
                        Some(OpenContainer {
                            kind: ContainerKind::Object,
                            ..
                        }) => Expect::ObjectCommaOrClose,
                        Some(OpenContainer {
                            kind: ContainerKind::Array,
                            ..
                        }) => Expect::ArrayCommaOrClose,
                        None => Expect::Done,
                    };
                }
                _ => return None,
            },
            Expect::Done => unreachable!(),
        }
    }

    if !stack.is_empty() {
        return None;
    }

    if has_single_line_fold {
        let mut write = 0usize;
        let mut read = 0usize;
        while read < folds.len() {
            if folds[read + 1] != 0 {
                if write != read {
                    folds.copy_within(read..read + 4, write);
                }
                write += 4;
            }
            read += 4;
        }
        folds.truncate(write);
    }

    if needs_fold_sort && folds.len() >= 8 {
        let mut grouped: Vec<[u32; 4]> = folds
            .chunks_exact(4)
            .map(|c| [c[0], c[1], c[2], c[3]])
            .collect();
        grouped.sort_unstable();
        folds.clear();
        for f in grouped {
            folds.extend_from_slice(&f);
        }
    }

    Some(SyntaxResult {
        highlights,
        folds,
        brackets,
        diagnostics: "[]".into(),
    })
}
