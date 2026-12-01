//! Structural and string-newline repair for broken JSON and JSON5 documents.

/// Repairs broken JSON/JSON5 by stripping raw newlines inside string literals
/// and keys and balancing missing or mismatched `{}` and `[]` delimiters.
pub(crate) fn repair(source: &str) -> String {
    if source.is_empty() {
        return String::new();
    }

    let (cleaned, pass1_changed, counts) = clean_newlines_and_count_delimiters(source);
    let (balanced, pass2_changed) = balance_brackets(&cleaned, counts);
    if pass2_changed {
        balanced
    } else if pass1_changed {
        cleaned
    } else {
        source.to_owned()
    }
}

#[derive(Default)]
struct DelimiterCounts {
    open_curly: usize,
    close_curly: usize,
    open_square: usize,
    close_square: usize,
}

impl DelimiterCounts {
    fn record_open(&mut self, ch: char) {
        match ch {
            '{' => self.open_curly += 1,
            '[' => self.open_square += 1,
            _ => {}
        }
    }

    fn record_close(&mut self, ch: char) {
        match ch {
            '}' => self.close_curly += 1,
            ']' => self.close_square += 1,
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
enum Pass1Container {
    Object { expecting_key: bool },
    Array,
}

fn is_expecting_key(containers: &[Pass1Container], root_expecting_key: bool) -> bool {
    match containers.last() {
        Some(Pass1Container::Object { expecting_key }) => *expecting_key,
        Some(Pass1Container::Array) => false,
        None => root_expecting_key,
    }
}

fn set_expecting_key(
    containers: &mut [Pass1Container],
    root_expecting_key: &mut bool,
    value: bool,
) {
    match containers.last_mut() {
        Some(Pass1Container::Object { expecting_key }) => *expecting_key = value,
        Some(Pass1Container::Array) => {}
        None => *root_expecting_key = value,
    }
}

fn is_key_ident_start(ch: char) -> bool {
    ch.is_alphabetic() || matches!(ch, '_' | '$')
}

fn is_key_ident_continue(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$')
}

fn is_bare_literal_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$' | '+' | '-' | '.')
}

#[derive(Clone, Copy)]
enum BareLiteralAutomaton {
    Start,
    Signed,
    Zero,
    HexStart,
    Hex,
    Int,
    LeadingDot,
    Frac,
    ExpStart,
    ExpSign,
    Exp,
    Keyword(&'static str, usize),
    Invalid,
}

impl BareLiteralAutomaton {
    fn step(self, ch: char) -> Self {
        match self {
            Self::Start => match ch {
                't' => Self::Keyword("true", 1),
                'f' => Self::Keyword("false", 1),
                'n' => Self::Keyword("null", 1),
                'I' => Self::Keyword("Infinity", 1),
                'N' => Self::Keyword("NaN", 1),
                '+' | '-' => Self::Signed,
                '0' => Self::Zero,
                '1'..='9' => Self::Int,
                '.' => Self::LeadingDot,
                _ => Self::Invalid,
            },
            Self::Signed => match ch {
                'I' => Self::Keyword("Infinity", 1),
                'N' => Self::Keyword("NaN", 1),
                '0' => Self::Zero,
                '1'..='9' => Self::Int,
                '.' => Self::LeadingDot,
                _ => Self::Invalid,
            },
            Self::Zero => match ch {
                'x' | 'X' => Self::HexStart,
                '.' => Self::Frac,
                'e' | 'E' => Self::ExpStart,
                _ => Self::Invalid,
            },
            Self::HexStart | Self::Hex => {
                if ch.is_ascii_hexdigit() {
                    Self::Hex
                } else {
                    Self::Invalid
                }
            }
            Self::Int => match ch {
                '0'..='9' => Self::Int,
                '.' => Self::Frac,
                'e' | 'E' => Self::ExpStart,
                _ => Self::Invalid,
            },
            Self::LeadingDot => match ch {
                '0'..='9' => Self::Frac,
                _ => Self::Invalid,
            },
            Self::Frac => match ch {
                '0'..='9' => Self::Frac,
                'e' | 'E' => Self::ExpStart,
                _ => Self::Invalid,
            },
            Self::ExpStart => match ch {
                '+' | '-' => Self::ExpSign,
                '0'..='9' => Self::Exp,
                _ => Self::Invalid,
            },
            Self::ExpSign | Self::Exp => match ch {
                '0'..='9' => Self::Exp,
                _ => Self::Invalid,
            },
            Self::Keyword(word, matched) => {
                if matched < word.len()
                    && ch.is_ascii()
                    && word.as_bytes()[matched] == ch as u8
                {
                    Self::Keyword(word, matched + 1)
                } else {
                    Self::Invalid
                }
            }
            Self::Invalid => Self::Invalid,
        }
    }

    fn feed_str(mut self, text: &str) -> Self {
        for ch in text.chars() {
            self = self.step(ch);
            if !self.is_alive() {
                break;
            }
        }
        self
    }

    fn is_alive(self) -> bool {
        !matches!(self, Self::Invalid)
    }

    fn is_accepting(self) -> bool {
        matches!(
            self,
            Self::Zero | Self::Int | Self::Hex | Self::Frac | Self::Exp
        ) || matches!(self, Self::Keyword(word, matched) if matched == word.len())
    }
}

fn scan_bare_segment(text: &str, start: usize) -> usize {
    let mut pos = start;
    while pos < text.len() {
        let ch = text[pos..].chars().next().expect("valid utf8");
        if !is_bare_literal_char(ch) {
            break;
        }
        pos += ch.len_utf8();
    }
    pos
}

/// Checks whether `text[start..]` is a valid JSON/JSON5 bare literal split across
/// one or more newlines (for example `+Inf\ninity`, `0xde\ncaf`, `tr\nue`) and
/// returns the end byte offset and contiguous segments to join.
fn scan_broken_bare_literal(text: &str, start: usize) -> Option<(usize, Vec<(usize, usize)>)> {
    let seg0_end = scan_bare_segment(text, start);
    if seg0_end == start {
        return None;
    }

    let mut automaton = BareLiteralAutomaton::Start.feed_str(&text[start..seg0_end]);
    if !automaton.is_alive() {
        return None;
    }

    let mut pos = seg0_end;
    let mut segments = vec![(start, seg0_end)];
    let mut best: Option<(usize, usize)> = None;

    loop {
        let mut gap_has_newline = false;
        while pos < text.len() {
            let ch = text[pos..].chars().next().expect("valid utf8");
            if matches!(ch, '\r' | '\n') {
                gap_has_newline = true;
                pos += ch.len_utf8();
            } else if ch == ' ' || ch == '\t' {
                pos += 1;
            } else {
                break;
            }
        }
        if !gap_has_newline {
            break;
        }

        let seg_start = pos;
        let seg_end = scan_bare_segment(text, seg_start);
        if seg_end == seg_start {
            break;
        }

        // Do not merge a key on the following line into the preceding value.
        let mut after_ws = seg_end;
        while after_ws < text.len() {
            let ch = text[after_ws..].chars().next().expect("valid utf8");
            if ch == ' ' || ch == '\t' {
                after_ws += 1;
            } else {
                break;
            }
        }
        if text[after_ws..].starts_with(':') {
            break;
        }

        automaton = automaton.feed_str(&text[seg_start..seg_end]);
        if !automaton.is_alive() {
            break;
        }
        segments.push((seg_start, seg_end));
        pos = seg_end;
        if automaton.is_accepting() {
            best = Some((seg_end, segments.len()));
        }
    }

    let (end_pos, count) = best?;
    if count <= 1 {
        return None;
    }
    segments.truncate(count);
    Some((end_pos, segments))
}

/// Checks whether `text[start..]` is a newline-broken unquoted identifier key
/// ending before `:` and returns the byte offset just before `:` plus the
/// identifier segments to concatenate.
fn scan_broken_unquoted_key(text: &str, start: usize) -> Option<(usize, Vec<(usize, usize)>)> {
    let mut pos = start;
    let first_ch = text[pos..].chars().next()?;
    if !is_key_ident_start(first_ch) {
        return None;
    }

    let first_seg_start = pos;
    pos += first_ch.len_utf8();
    while pos < text.len() {
        let ch = text[pos..].chars().next().expect("valid utf8");
        if !is_key_ident_continue(ch) {
            break;
        }
        pos += ch.len_utf8();
    }
    let mut segments = vec![(first_seg_start, pos)];
    let mut saw_newline_gap = false;

    loop {
        let ws_start = pos;
        let mut gap_has_newline = false;
        while pos < text.len() {
            let ch = text[pos..].chars().next().expect("valid utf8");
            if matches!(ch, '\r' | '\n') {
                gap_has_newline = true;
                pos += ch.len_utf8();
            } else if ch == ' ' || ch == '\t' {
                pos += 1;
            } else {
                break;
            }
        }
        if !gap_has_newline {
            if saw_newline_gap && pos < text.len() && text[pos..].starts_with(':') {
                return Some((ws_start, segments));
            }
            return None;
        }

        let Some(next_ch) = text[pos..].chars().next() else {
            return None;
        };
        if !is_key_ident_continue(next_ch) {
            return None;
        }
        saw_newline_gap = true;
        let seg_start = pos;
        pos += next_ch.len_utf8();
        while pos < text.len() {
            let ch = text[pos..].chars().next().expect("valid utf8");
            if !is_key_ident_continue(ch) {
                break;
            }
            pos += ch.len_utf8();
        }
        segments.push((seg_start, pos));
    }
}

fn clean_newlines_and_count_delimiters(source: &str) -> (String, bool, DelimiterCounts) {
    let mut out = String::with_capacity(source.len());
    let mut changed = false;
    let mut counts = DelimiterCounts::default();

    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut containers: Vec<Pass1Container> = Vec::new();
    let mut root_expecting_key = true;

    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < source.len() {
        if line_comment {
            let ch = source[i..].chars().next().expect("valid utf8");
            out.push(ch);
            i += ch.len_utf8();
            if matches!(ch, '\n' | '\r') {
                line_comment = false;
            }
            continue;
        }
        if block_comment {
            if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                out.push_str("*/");
                i += 2;
                block_comment = false;
            } else {
                let ch = source[i..].chars().next().expect("valid utf8");
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }
        if let Some(delim) = quote {
            let ch = source[i..].chars().next().expect("valid utf8");
            if escaped {
                escaped = false;
                out.push(ch);
                i += ch.len_utf8();
                // Valid JSON5 line continuation `\<CR><LF>` consumes the LF too.
                if ch == '\r' && bytes.get(i) == Some(&b'\n') {
                    out.push('\n');
                    i += 1;
                }
            } else if ch == '\\' {
                escaped = true;
                out.push(ch);
                i += 1;
            } else if ch == delim {
                quote = None;
                out.push(ch);
                i += 1;
            } else if matches!(ch, '\r' | '\n') {
                // Drop raw unescaped newlines inside quoted strings and keys.
                changed = true;
                i += 1;
            } else {
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }

        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            out.push_str("//");
            i += 2;
            line_comment = true;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push_str("/*");
            i += 2;
            block_comment = true;
            continue;
        }

        let ch = source[i..].chars().next().expect("valid utf8");
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                out.push(ch);
                i += 1;
            }
            '{' => {
                set_expecting_key(&mut containers, &mut root_expecting_key, false);
                containers.push(Pass1Container::Object {
                    expecting_key: true,
                });
                counts.record_open('{');
                out.push('{');
                i += 1;
            }
            '[' => {
                set_expecting_key(&mut containers, &mut root_expecting_key, false);
                containers.push(Pass1Container::Array);
                counts.record_open('[');
                out.push('[');
                i += 1;
            }
            '}' => {
                if let Some(pos) = containers
                    .iter()
                    .rposition(|frame| matches!(frame, Pass1Container::Object { .. }))
                {
                    containers.truncate(pos);
                }
                counts.record_close('}');
                out.push('}');
                i += 1;
            }
            ']' => {
                if let Some(pos) = containers
                    .iter()
                    .rposition(|frame| matches!(frame, Pass1Container::Array))
                {
                    containers.truncate(pos);
                }
                counts.record_close(']');
                out.push(']');
                i += 1;
            }
            ':' => {
                set_expecting_key(&mut containers, &mut root_expecting_key, false);
                out.push(':');
                i += 1;
            }
            ',' => {
                set_expecting_key(&mut containers, &mut root_expecting_key, true);
                out.push(',');
                i += 1;
            }
            _ if is_expecting_key(&containers, root_expecting_key) && is_key_ident_start(ch) => {
                if let Some((next_pos, segments)) = scan_broken_unquoted_key(source, i) {
                    for (seg_start, seg_end) in segments {
                        out.push_str(&source[seg_start..seg_end]);
                    }
                    changed = true;
                    i = next_pos;
                } else if containers.is_empty()
                    && let Some((next_pos, segments)) = scan_broken_bare_literal(source, i)
                {
                    for (seg_start, seg_end) in segments {
                        out.push_str(&source[seg_start..seg_end]);
                    }
                    changed = true;
                    i = next_pos;
                } else {
                    let seg_end = scan_bare_segment(source, i).max(i + ch.len_utf8());
                    out.push_str(&source[i..seg_end]);
                    i = seg_end;
                }
            }
            _ if (!is_expecting_key(&containers, root_expecting_key) || containers.is_empty())
                && is_bare_literal_char(ch) =>
            {
                if let Some((next_pos, segments)) = scan_broken_bare_literal(source, i) {
                    for (seg_start, seg_end) in segments {
                        out.push_str(&source[seg_start..seg_end]);
                    }
                    changed = true;
                    i = next_pos;
                } else {
                    let seg_end = scan_bare_segment(source, i);
                    out.push_str(&source[i..seg_end]);
                    i = seg_end;
                }
            }
            _ => {
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    if let Some(delim) = quote {
        if escaped {
            out.push('\\');
        }
        out.push(delim);
        changed = true;
    }

    (out, changed, counts)
}

#[derive(Clone, Copy)]
struct OpenFrame {
    open: char,
    open_line: usize,
    indent_start: usize,
    indent_end: usize,
    entry_start: Option<usize>,
    entry_first_char: Option<char>,
    saw_colon: bool,
    after_colon: bool,
    pending_comma_end: Option<(usize, usize)>,
    last_token_preceded_by_comma: Option<(usize, usize)>,
    before_last_token_end: usize,
    before_last_token_line: usize,
}

impl OpenFrame {
    fn new(open: char, open_line: usize, indent_start: usize, indent_end: usize) -> Self {
        Self {
            open,
            open_line,
            indent_start,
            indent_end,
            entry_start: None,
            entry_first_char: None,
            saw_colon: false,
            after_colon: false,
            pending_comma_end: None,
            last_token_preceded_by_comma: None,
            before_last_token_end: 0,
            before_last_token_line: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct LeadingOpen {
    open: char,
    close_line: usize,
    indent_start: usize,
    indent_end: usize,
}

struct LineTracker {
    line_number: usize,
    current_line_start: usize,
    current_line_indent_end: usize,
    at_line_indent: bool,
    newline: Option<&'static str>,
}

impl LineTracker {
    fn new() -> Self {
        Self {
            line_number: 0,
            current_line_start: 0,
            current_line_indent_end: 0,
            at_line_indent: true,
            newline: None,
        }
    }

    fn newline(&self) -> &'static str {
        self.newline.unwrap_or("\n")
    }

    fn on_newline(&mut self, line_start: usize) {
        self.line_number += 1;
        self.current_line_start = line_start;
        self.current_line_indent_end = line_start;
        self.at_line_indent = true;
    }

    fn push_code_char(&mut self, out: &mut String, ch: char) {
        out.push(ch);
        self.at_line_indent = false;
    }

    fn push_code_str(&mut self, out: &mut String, s: &str) {
        out.push_str(s);
        self.at_line_indent = false;
    }

    fn push_non_code_char(
        &mut self,
        out: &mut String,
        bytes: &[u8],
        i: &mut usize,
        ch: char,
        track_indent: bool,
    ) -> bool {
        if ch == '\n' {
            out.push('\n');
            self.newline.get_or_insert("\n");
            self.on_newline(out.len());
            true
        } else if ch == '\r' {
            if bytes.get(*i) == Some(&b'\n') {
                *i += 1;
                out.push_str("\r\n");
                self.newline.get_or_insert("\r\n");
            } else {
                out.push('\r');
            }
            self.on_newline(out.len());
            true
        } else {
            out.push(ch);
            if track_indent && self.at_line_indent && matches!(ch, ' ' | '\t') {
                self.current_line_indent_end = out.len();
            } else {
                self.at_line_indent = false;
            }
            false
        }
    }
}

fn matching_close(open: char) -> char {
    if open == '{' { '}' } else { ']' }
}

fn matching_open(close: char) -> char {
    if close == '}' { '{' } else { '[' }
}

fn mark_entry_start(stack: &mut [OpenFrame], offset: usize, ch: char) {
    if let Some(frame) = stack.last_mut()
        && frame.entry_start.is_none()
    {
        frame.entry_start = Some(offset);
        frame.entry_first_char = Some(ch);
    }
}

fn record_token_start(
    stack: &mut [OpenFrame],
    pos_in_out: usize,
    last_code_end: usize,
    last_code_line: usize,
    ch: char,
) {
    mark_entry_start(stack, pos_in_out, ch);
    if let Some(frame) = stack.last_mut() {
        frame.last_token_preceded_by_comma = frame.pending_comma_end.take();
        frame.before_last_token_end = last_code_end;
        frame.before_last_token_line = last_code_line;
    }
}

fn push_frame(
    stack: &mut Vec<OpenFrame>,
    stack_curly: &mut usize,
    stack_square: &mut usize,
    open: char,
    lines: &LineTracker,
) {
    if open == '{' {
        *stack_curly += 1;
    } else {
        *stack_square += 1;
    }
    stack.push(OpenFrame::new(
        open,
        lines.line_number,
        lines.current_line_start,
        lines.current_line_indent_end,
    ));
}

fn pop_frame(
    stack: &mut Vec<OpenFrame>,
    stack_curly: &mut usize,
    stack_square: &mut usize,
) -> Option<OpenFrame> {
    let frame = stack.pop()?;
    if frame.open == '{' {
        *stack_curly = stack_curly.saturating_sub(1);
    } else {
        *stack_square = stack_square.saturating_sub(1);
    }
    Some(frame)
}

fn has_enough_future_closes(
    open: char,
    stack_curly: usize,
    stack_square: usize,
    rem: &DelimiterCounts,
) -> bool {
    match open {
        '{' => rem.close_curly >= stack_curly + rem.open_curly,
        '[' => rem.close_square >= stack_square + rem.open_square,
        _ => false,
    }
}

fn format_closers(
    out: &str,
    frames: &[OpenFrame],
    anchor_line: usize,
    newline: &str,
) -> String {
    let mut closers = String::with_capacity(frames.len() * 4);
    for frame in frames {
        if anchor_line > frame.open_line {
            closers.push_str(newline);
            closers.push_str(&out[frame.indent_start..frame.indent_end]);
        }
        closers.push(matching_close(frame.open));
    }
    closers
}

fn multiline_closer_insert_pos(out: &str, start: usize, at_eof: bool) -> usize {
    let bytes = out.as_bytes();
    let mut pos = start;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    if bytes.get(pos..pos + 2) == Some(b"//") {
        pos += 2;
        while pos < bytes.len() && !matches!(bytes[pos], b'\n' | b'\r') {
            pos += 1;
        }
    }
    if matches!(bytes.get(pos), Some(b'\n' | b'\r')) || (at_eof && pos == bytes.len()) {
        pos
    } else {
        start
    }
}

fn balance_brackets(source: &str, counts: DelimiterCounts) -> (String, bool) {
    let mut rem = counts;
    let mut out = String::with_capacity(source.len() + 16);
    let mut changed = false;

    let mut stack: Vec<OpenFrame> = Vec::new();
    let mut stack_curly = 0usize;
    let mut stack_square = 0usize;
    let mut line_tracker = LineTracker::new();

    let mut first_code_start: Option<usize> = None;
    let mut first_code_char: Option<char> = None;
    let mut first_code_line = 0usize;
    let mut first_code_line_start = 0usize;
    let mut first_code_line_indent_end = 0usize;
    let mut last_code_end = 0usize;
    let mut last_code_line = 0usize;

    let mut leading_opens: Vec<LeadingOpen> = Vec::new();
    let mut pending_inserts: Vec<(usize, String)> = Vec::new();

    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;

    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < source.len() {
        if line_comment {
            let ch = source[i..].chars().next().expect("valid utf8");
            i += ch.len_utf8();
            if line_tracker.push_non_code_char(&mut out, bytes, &mut i, ch, false) {
                line_comment = false;
            }
            continue;
        }
        if block_comment {
            if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                line_tracker.push_code_str(&mut out, "*/");
                i += 2;
                block_comment = false;
            } else {
                let ch = source[i..].chars().next().expect("valid utf8");
                i += ch.len_utf8();
                line_tracker.push_non_code_char(&mut out, bytes, &mut i, ch, false);
            }
            continue;
        }
        if let Some(delim) = quote {
            let ch = source[i..].chars().next().expect("valid utf8");
            i += ch.len_utf8();
            line_tracker.push_non_code_char(&mut out, bytes, &mut i, ch, false);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == delim {
                quote = None;
                last_code_end = out.len();
                last_code_line = line_tracker.line_number;
            }
            continue;
        }

        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            line_tracker.push_code_str(&mut out, "//");
            i += 2;
            line_comment = true;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            line_tracker.push_code_str(&mut out, "/*");
            i += 2;
            block_comment = true;
            continue;
        }

        let ch = source[i..].chars().next().expect("valid utf8");
        i += ch.len_utf8();

        if ch.is_whitespace() {
            line_tracker.push_non_code_char(&mut out, bytes, &mut i, ch, true);
            continue;
        }

        let pos_in_out = out.len();
        if first_code_start.is_none() && !matches!(ch, '}' | ']') {
            first_code_start = Some(pos_in_out);
            first_code_char = Some(ch);
            first_code_line = line_tracker.line_number;
            first_code_line_start = line_tracker.current_line_start;
            first_code_line_indent_end = line_tracker.current_line_indent_end;
        }

        match ch {
            '"' | '\'' => {
                record_token_start(&mut stack, pos_in_out, last_code_end, last_code_line, ch);
                quote = Some(ch);
                line_tracker.push_code_char(&mut out, ch);
                last_code_end = out.len();
                last_code_line = line_tracker.line_number;
            }
            '{' | '[' => {
                if ch == '{' {
                    rem.open_curly -= 1;
                } else {
                    rem.open_square -= 1;
                }
                record_token_start(&mut stack, pos_in_out, last_code_end, last_code_line, ch);
                push_frame(
                    &mut stack,
                    &mut stack_curly,
                    &mut stack_square,
                    ch,
                    &line_tracker,
                );
                line_tracker.push_code_char(&mut out, ch);
                last_code_end = out.len();
                last_code_line = line_tracker.line_number;
            }
            '}' | ']' => {
                if ch == '}' {
                    rem.close_curly -= 1;
                } else {
                    rem.close_square -= 1;
                }
                let expected_open = matching_open(ch);
                if stack.last().is_some_and(|frame| frame.open == expected_open) {
                    pop_frame(&mut stack, &mut stack_curly, &mut stack_square);
                    line_tracker.push_code_char(&mut out, ch);
                    last_code_end = out.len();
                    last_code_line = line_tracker.line_number;
                } else if ch == ']'
                    && let Some(&top) = stack.last()
                    && top.open == '{'
                    && top.after_colon
                    && let Some(entry_start) = top.entry_start
                    && top.entry_first_char != Some('[')
                    && has_enough_future_closes('{', stack_curly, stack_square, &rem)
                    && (!stack.iter().any(|frame| frame.open == '[')
                        || has_enough_future_closes('[', stack_curly, stack_square, &rem))
                {
                    pending_inserts.push((entry_start, "[".to_owned()));
                    if let Some(frame) = stack.last_mut() {
                        frame.entry_first_char = Some('[');
                    }
                    line_tracker.push_code_char(&mut out, ']');
                    last_code_end = out.len();
                    last_code_line = line_tracker.line_number;
                    changed = true;
                } else if ch == '}'
                    && let Some(&top) = stack.last()
                    && top.open == '['
                    && top.saw_colon
                    && let Some(entry_start) = top.entry_start
                    && top.entry_first_char != Some('{')
                    && has_enough_future_closes('[', stack_curly, stack_square, &rem)
                    && (!stack.iter().any(|frame| frame.open == '{')
                        || has_enough_future_closes('{', stack_curly, stack_square, &rem))
                {
                    pending_inserts.push((entry_start, "{".to_owned()));
                    if let Some(frame) = stack.last_mut() {
                        frame.entry_first_char = Some('{');
                        frame.saw_colon = false;
                    }
                    line_tracker.push_code_char(&mut out, '}');
                    last_code_end = out.len();
                    last_code_line = line_tracker.line_number;
                    changed = true;
                } else if let Some(match_idx) =
                    stack.iter().rposition(|frame| frame.open == expected_open)
                {
                    let mut inner_frames = Vec::with_capacity(stack.len() - match_idx - 1);
                    while stack.len() > match_idx + 1 {
                        let inner = pop_frame(&mut stack, &mut stack_curly, &mut stack_square)
                            .expect("inner frame exists");
                        inner_frames.push(inner);
                    }
                    if !inner_frames.is_empty() {
                        let closers = format_closers(
                            &out,
                            &inner_frames,
                            last_code_line,
                            line_tracker.newline(),
                        );
                        let insert_pos = if closers.starts_with(['\n', '\r']) {
                            multiline_closer_insert_pos(&out, last_code_end, false)
                        } else {
                            last_code_end
                        };
                        pending_inserts.push((insert_pos, closers));
                        changed = true;
                    }
                    pop_frame(&mut stack, &mut stack_curly, &mut stack_square);
                    line_tracker.push_code_char(&mut out, ch);
                    last_code_end = out.len();
                    last_code_line = line_tracker.line_number;
                } else if let Some(&top) = stack.last() {
                    if !has_enough_future_closes(top.open, stack_curly, stack_square, &rem) {
                        pop_frame(&mut stack, &mut stack_curly, &mut stack_square);
                        line_tracker.push_code_char(&mut out, matching_close(top.open));
                        last_code_end = out.len();
                        last_code_line = line_tracker.line_number;
                        changed = true;
                    } else {
                        // Drop stray unmatched closer.
                        changed = true;
                    }
                } else if ch == ']' {
                    if first_code_start.is_some() {
                        leading_opens.push(LeadingOpen {
                            open: '[',
                            close_line: line_tracker.line_number,
                            indent_start: line_tracker.current_line_start,
                            indent_end: line_tracker.current_line_indent_end,
                        });
                        first_code_char = Some('[');
                        line_tracker.push_code_char(&mut out, ']');
                    } else {
                        first_code_start = Some(pos_in_out);
                        first_code_char = Some('[');
                        first_code_line = line_tracker.line_number;
                        first_code_line_start = line_tracker.current_line_start;
                        first_code_line_indent_end = line_tracker.current_line_indent_end;
                        line_tracker.push_code_str(&mut out, "[]");
                    }
                    last_code_end = out.len();
                    last_code_line = line_tracker.line_number;
                    changed = true;
                } else if first_code_char.is_some_and(|first| first != '{') {
                    leading_opens.push(LeadingOpen {
                        open: '{',
                        close_line: line_tracker.line_number,
                        indent_start: line_tracker.current_line_start,
                        indent_end: line_tracker.current_line_indent_end,
                    });
                    first_code_char = Some('{');
                    line_tracker.push_code_char(&mut out, '}');
                    last_code_end = out.len();
                    last_code_line = line_tracker.line_number;
                    changed = true;
                } else if first_code_start.is_none() {
                    first_code_start = Some(pos_in_out);
                    first_code_char = Some('{');
                    first_code_line = line_tracker.line_number;
                    first_code_line_start = line_tracker.current_line_start;
                    first_code_line_indent_end = line_tracker.current_line_indent_end;
                    line_tracker.push_code_str(&mut out, "{}");
                    last_code_end = out.len();
                    last_code_line = line_tracker.line_number;
                    changed = true;
                } else {
                    // Stray extra '}' when top-level object already closed.
                    changed = true;
                }
            }
            ':' => {
                if stack.last().is_some_and(|frame| frame.open == '[')
                    && let Some(obj_idx) = stack.iter().rposition(|frame| frame.open == '{')
                    && stack_square + rem.open_square > rem.close_square
                {
                    let top = stack.last().expect("top frame exists");
                    let preceded_by_comma = top.last_token_preceded_by_comma;
                    let before_token_end = top.before_last_token_end;
                    let before_token_line = top.before_last_token_line;
                    let mut inner_frames = Vec::with_capacity(stack.len() - obj_idx - 1);
                    while stack.len() > obj_idx + 1 {
                        let inner = pop_frame(&mut stack, &mut stack_curly, &mut stack_square)
                            .expect("array frame exists");
                        inner_frames.push(inner);
                    }
                    if let Some((before_comma_end, before_comma_line)) = preceded_by_comma {
                        let closers = format_closers(
                            &out,
                            &inner_frames,
                            before_comma_line,
                            line_tracker.newline(),
                        );
                        pending_inserts.push((before_comma_end, closers));
                    } else {
                        let mut closers = format_closers(
                            &out,
                            &inner_frames,
                            before_token_line,
                            line_tracker.newline(),
                        );
                        let insert_pos = if closers.starts_with(['\n', '\r']) {
                            multiline_closer_insert_pos(&out, before_token_end, false)
                        } else {
                            before_token_end
                        };
                        closers.push(',');
                        pending_inserts.push((insert_pos, closers));
                    }
                    changed = true;
                }
                if let Some(frame) = stack.last_mut() {
                    frame.saw_colon = true;
                    frame.after_colon = true;
                    if frame.open == '{' {
                        frame.entry_start = None;
                        frame.entry_first_char = None;
                        frame.pending_comma_end = None;
                        frame.last_token_preceded_by_comma = None;
                    }
                }
                line_tracker.push_code_char(&mut out, ':');
                last_code_end = out.len();
                last_code_line = line_tracker.line_number;
            }
            ',' => {
                if let Some(frame) = stack.last_mut() {
                    frame.pending_comma_end = Some((last_code_end, last_code_line));
                    if frame.open == '[' && !frame.saw_colon {
                        frame.entry_start = None;
                        frame.entry_first_char = None;
                        frame.after_colon = false;
                    } else if frame.open == '{' && !frame.after_colon {
                        frame.entry_start = None;
                        frame.entry_first_char = None;
                    }
                }
                line_tracker.push_code_char(&mut out, ',');
                last_code_end = out.len();
                last_code_line = line_tracker.line_number;
            }
            _ => {
                record_token_start(&mut stack, pos_in_out, last_code_end, last_code_line, ch);
                line_tracker.push_code_char(&mut out, ch);
                while i < source.len() {
                    if bytes[i] == b'/' && matches!(bytes.get(i + 1), Some(b'/' | b'*')) {
                        break;
                    }
                    let next_ch = source[i..].chars().next().expect("valid utf8");
                    if next_ch.is_whitespace()
                        || matches!(next_ch, '"' | '\'' | '{' | '[' | '}' | ']' | ':' | ',')
                    {
                        break;
                    }
                    line_tracker.push_code_char(&mut out, next_ch);
                    i += next_ch.len_utf8();
                }
                last_code_end = out.len();
                last_code_line = line_tracker.line_number;
            }
        }
    }

    if !stack.is_empty() {
        let mut eof_frames = Vec::with_capacity(stack.len());
        while let Some(frame) = pop_frame(&mut stack, &mut stack_curly, &mut stack_square) {
            eof_frames.push(frame);
        }
        let closers = format_closers(&out, &eof_frames, last_code_line, line_tracker.newline());
        let insert_pos = if closers.starts_with(['\n', '\r']) {
            multiline_closer_insert_pos(&out, last_code_end, true)
        } else {
            last_code_end
        };
        pending_inserts.push((insert_pos, closers));
        changed = true;
    }

    if !changed {
        return (out, false);
    }

    if leading_opens.is_empty() && pending_inserts.is_empty() {
        return (out, true);
    }

    let mut all_inserts = Vec::with_capacity(leading_opens.len().min(2) + pending_inserts.len());
    if !leading_opens.is_empty() {
        let mut multiline_opens = String::new();
        let mut inline_opens = String::new();
        let newline = line_tracker.newline();
        for entry in leading_opens.into_iter().rev() {
            if entry.close_line > first_code_line {
                multiline_opens.push_str(&out[entry.indent_start..entry.indent_end]);
                multiline_opens.push(entry.open);
                multiline_opens.push_str(newline);
            } else {
                inline_opens.push(entry.open);
            }
        }
        if !multiline_opens.is_empty() {
            let start = first_code_start.unwrap_or(0);
            let insert_pos = if start == first_code_line_indent_end {
                first_code_line_start
            } else {
                start
            };
            all_inserts.push((insert_pos, multiline_opens));
        }
        if !inline_opens.is_empty() {
            all_inserts.push((first_code_start.unwrap_or(0), inline_opens));
        }
    }
    all_inserts.extend(pending_inserts);
    all_inserts.sort_by_key(|(offset, _)| *offset);

    let extra: usize = all_inserts.iter().map(|(_, text)| text.len()).sum();
    let mut final_out = String::with_capacity(out.len() + extra);
    let mut cursor = 0usize;
    for (offset, text) in all_inserts {
        if offset > cursor {
            final_out.push_str(&out[cursor..offset]);
            cursor = offset;
        }
        final_out.push_str(&text);
    }
    if cursor < out.len() {
        final_out.push_str(&out[cursor..]);
    }
    (final_out, true)
}

#[cfg(test)]
mod tests {
    use super::repair;

    fn assert_repairs(broken: &str, expected: &str) {
        let actual = repair(broken);
        assert_eq!(actual, expected, "repair failed for:\n{broken}");
        assert_eq!(
            repair(&actual),
            actual,
            "repair should be idempotent for:\n{actual}"
        );
    }

    #[test]
    fn repairs_aijsonmedic_missing_bracket_examples() {
        assert_repairs(r#"{"items": [1, 2, 3}"#, r#"{"items": [1, 2, 3]}"#);
        assert_repairs(
            r#"{"user": {"id": 1, "name": "Ana"}"#,
            r#"{"user": {"id": 1, "name": "Ana"}}"#,
        );
        assert_repairs(r#"{"tags": ["a", "b"}"#, r#"{"tags": ["a", "b"]}"#);
        assert_repairs(
            r#"{"rows": [{"id": 1}, {"id": 2"#,
            r#"{"rows": [{"id": 1}, {"id": 2}]}"#,
        );
        assert_repairs(
            "{\"a\": [{\"b\": 1}, {\"c\": 2}\n}",
            "{\"a\": [{\"b\": 1}, {\"c\": 2}]\n}",
        );
    }

    #[test]
    fn removes_extra_newlines_in_string_literals_and_keys() {
        assert_repairs(
            "{\"k\ney\": \"hello\nworld\", 's': 'a\r\nb\rc'}",
            "{\"key\": \"helloworld\", 's': 'abc'}",
        );
        // Preserves valid JSON5 escaped line continuations and escaped backslashes.
        assert_repairs(
            "{\"cont\": \"a\\\nb\\\r\nc\", \"raw\": \"x\\\\\ny\"}",
            "{\"cont\": \"a\\\nb\\\r\nc\", \"raw\": \"x\\\\y\"}",
        );
        // Unquoted JSON5 key broken by newlines is joined when followed by ':'.
        assert_repairs(
            "{\n  first_\n  name: \"Alice\",\n  a_\n\tb_\n  c: 1\n}",
            "{\n  first_name: \"Alice\",\n  a_b_c: 1\n}",
        );
        // Does not merge value on previous line with next unquoted key.
        assert_repairs("{\n  a: true\n  b: 2\n}", "{\n  a: true\n  b: 2\n}");
        // Preserves multibyte UTF-8 boundaries across stripped newlines and keys.
        assert_repairs(
            "{\"k\néy\": \"héllo\nwörld\", clé_\n  nom: 'a\nb'",
            "{\"kéy\": \"héllowörld\", clé_nom: 'ab'}",
        );
    }

    #[test]
    fn repairs_newline_split_bare_literals() {
        assert_repairs(
            "{ unquotedKey: 'single-quoted strings are valid', numbers: [0xdecaf, +Inf\ninity, NaN, .5,], nested: { enabled: true, trailingComma: 'yes', }, }",
            "{ unquotedKey: 'single-quoted strings are valid', numbers: [0xdecaf, +Infinity, NaN, .5,], nested: { enabled: true, trailingComma: 'yes', }, }",
        );
        assert_repairs(
            "{\n  numbers: [\n    0xde\n    caf,\n    +Inf\n    inity,\n    +\n    Infinity,\n    -In\n    fin\n    ity,\n    N\n    aN,\n    .\n    5,\n  ],\n}",
            "{\n  numbers: [\n    0xdecaf,\n    +Infinity,\n    +Infinity,\n    -Infinity,\n    NaN,\n    .5,\n  ],\n}",
        );
        assert_repairs(
            "[tr\nue, fal\nse, nu\nll, 0\nxdecaf, 1e\n+10, 1e+\n10, 12\n34]",
            "[true, false, null, 0xdecaf, 1e+10, 1e+10, 1234]",
        );
        assert_repairs("+Inf\ninity", "+Infinity");
        assert_repairs("tr\nue", "true");

        // Does not merge across object keys, invalid numbers, adjacent literals, or suffixes.
        assert_repairs("{\n  a: 12\n  e3: 4\n}", "{\n  a: 12\n  e3: 4\n}");
        assert_repairs("[0\n5]", "[0\n5]");
        assert_repairs("[true\nfalse]", "[true\nfalse]");
        assert_repairs("[+Infinity\nNaN]", "[+Infinity\nNaN]");
        assert_repairs("[afal\nse]", "[afal\nse]");
    }

    #[test]
    fn closes_truncated_strings_and_trailing_backslash() {
        assert_repairs(
            r#"{"rows": [{"name": "Ali"#,
            r#"{"rows": [{"name": "Ali"}]}"#,
        );
        assert_repairs(r#"{"raw": "abc\"#, r#"{"raw": "abc\\"}"#);
    }

    #[test]
    fn repairs_missing_opening_mismatched_and_stray_closers() {
        assert_repairs(r#""a": 1}"#, r#"{"a": 1}"#);
        assert_repairs(r#"1, 2, 3]"#, r#"[1, 2, 3]"#);
        assert_repairs(r#""a": 1}]"#, r#"[{"a": 1}]"#);
        assert_repairs(r#"{"items": 1, 2, 3]}"#, r#"{"items": [1, 2, 3]}"#);
        assert_repairs(
            r#"{"a": 1, "items": 1, 2, 3]}"#,
            r#"{"a": 1, "items": [1, 2, 3]}"#,
        );
        assert_repairs(r#"[{"a": 1}, "b": 2}]"#, r#"[{"a": 1}, {"b": 2}]"#);
        assert_repairs(
            r#"[{"a": 1}, "b": 2, "c": 3}]"#,
            r#"[{"a": 1}, {"b": 2, "c": 3}]"#,
        );
        assert_repairs(r#"["a", "b"}"#, r#"["a", "b"]"#);
        assert_repairs(r#"{"a": 1]"#, r#"{"a": 1}"#);
        assert_repairs(r#"{"a": 1}}"#, r#"{"a": 1}"#);
        assert_repairs(r#"{"a": [1, 2]], "b": 3}"#, r#"{"a": [1, 2], "b": 3}"#);
        assert_repairs(r#"[{"a": 1}}, {"b": 2}]"#, r#"[{"a": 1}, {"b": 2}]"#);
        assert_repairs("}", "{}");
        assert_repairs("]", "[]");
    }

    #[test]
    fn closes_unclosed_array_before_sibling_object_key() {
        assert_repairs(
            "{\n  query: {\n    bool: {\n      filter: [\n        {\n          term: {\n            id: 1\n          }\n        },\n      must: [\n        \n      ]\n    }\n  }\n}",
            "{\n  query: {\n    bool: {\n      filter: [\n        {\n          term: {\n            id: 1\n          }\n        }\n      ],\n      must: [\n        \n      ]\n    }\n  }\n}",
        );
        assert_repairs(
            r#"{"filter": [{"id": 1}, "must": []}"#,
            r#"{"filter": [{"id": 1}], "must": []}"#,
        );
        assert_repairs(
            "{ filter: [ { term: { id: 1 } }\n  must: [] }",
            "{ filter: [ { term: { id: 1 } }],\n  must: [] }",
        );
        assert_repairs("{\n  filter: [\n  must: [] }", "{\n  filter: [],\n  must: [] }");
        assert_repairs("{\n  a: [ [ 1, 2,\n  b: 3 }", "{\n  a: [ [ 1, 2]],\n  b: 3 }");
        assert_repairs(
            r#"{"filter": [{"id": 1}, "must": [{"a": 1}, "b": 2}]}"#,
            r#"{"filter": [{"id": 1}], "must": [{"a": 1}, {"b": 2}]}"#,
        );
        // Balanced brackets inside an object still repair a missing '{' before '"b": 2}'.
        assert_repairs(
            r#"{"items": [{"a": 1}, "b": 2}]}"#,
            r#"{"items": [{"a": 1}, {"b": 2}]}"#,
        );
    }

    #[test]
    fn indents_added_brackets_in_multiline_documents() {
        // Missing multiple closing brackets at EOF.
        assert_repairs(
            "{\n  \"query\": {\n    \"bool\": {\n      \"filter\": [\n        {\n          \"term\": {\n            \"id\": 1\n          }",
            "{\n  \"query\": {\n    \"bool\": {\n      \"filter\": [\n        {\n          \"term\": {\n            \"id\": 1\n          }\n        }\n      ]\n    }\n  }\n}",
        );
        // Inline container on last line closes inline while outer multiline containers close on their own lines.
        assert_repairs(
            "{\n  \"rows\": [\n    {\"id\": 1},\n    {\"id\": 2",
            "{\n  \"rows\": [\n    {\"id\": 1},\n    {\"id\": 2}\n  ]\n}",
        );
        // Unclosed inner array before outer closing brace preserves indentation and trailing inline comment.
        assert_repairs(
            "{\n  items: [\n    1,\n    2 // last\n}",
            "{\n  items: [\n    1,\n    2 // last\n  ]\n}",
        );
        // Missing leading opening brackets on multiline fragment.
        assert_repairs(
            "  \"a\": 1,\n  \"b\": 2\n}",
            "{\n  \"a\": 1,\n  \"b\": 2\n}",
        );
        // Trailing newline and CRLF preservation.
        assert_repairs("{\n  \"a\": 1\n", "{\n  \"a\": 1\n}\n");
        assert_repairs("{\r\n  \"a\": [\r\n    1", "{\r\n  \"a\": [\r\n    1\r\n  ]\r\n}");
    }

    #[test]
    fn preserves_comments_and_valid_json5_unchanged() {
        let valid = "{\n  // comment { [ }\n  /* multi\n     line ] */\n  key: \"v [not bracket]\",\n  arr: [1, 2,],\n}\n";
        assert_repairs(valid, valid);
        assert_repairs(
            "{\n  items: [1, 2 // last\n}",
            "{\n  items: [1, 2] // last\n}",
        );
        assert_repairs("// header\n\"a\": 1}", "// header\n{\"a\": 1}");
        assert_repairs("", "");
        assert_repairs("   \n  ", "   \n  ");
    }
}
